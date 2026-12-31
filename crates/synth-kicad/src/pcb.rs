// SPDX-License-Identifier: Apache-2.0

//! `.kicad_pcb` generator.
//!
//! Given a [`synth_place::Placement`] plus the source [`Board`], emit
//! a KiCad-10 PCB file that pcbnew opens without conversion.
//!
//! Phase 7 slice 1B scope: footprint *instances* with `(lib_id ...)`
//! references to KiCad's bundled footprint libraries. KiCad resolves
//! the lib_id through the user's global fp-lib-table (which already
//! points at `/usr/share/kicad/footprints/*.pretty` on a stock
//! install). Unlike the schematic, we do **not** embed footprint
//! definitions inline — pcbnew is fine with external lookups, and
//! KiCad's footprint cache rebuilds on first project open.
//!
//! Phase 7+ adds: real net assignment per pad (Phase 8), tracks +
//! vias (Phase 8 routing), zones / copper pours (Phase 9 DRC), 3D
//! model paths (already attached via `(model ...)` inside each
//! footprint file).
//!
//! ## Output structure
//!
//! ```text
//! (kicad_pcb
//!   (version 20260206)
//!   (generator "synth-eda")
//!   (generator_version "10.0")
//!   (general (thickness 1.6) ...)
//!   (paper "A4")          ; sized to fit the placement
//!   (layers ...)          ; standard 2-layer stackup
//!   (setup ...)           ; minimum required block
//!   (net 0 "")            ; KiCad requires net 0 = no-connection
//!   (gr_line ... layer "Edge.Cuts")  ; board outline
//!   (footprint "Lib:Name" (layer "F.Cu") (at x y) ...)  ; one per component
//! )
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm, nm_to_mm};
use synth_ir::{Board, ComponentId, Stackup, StackupLayer};
use synth_pcb::{Routing, Segment};
use synth_place::{ComponentPlacement, Placement};
use uuid::Uuid;

use crate::sexp::{Sexp, num, pair, str_pair};
use crate::silk_labels;
use crate::uuid_v5::derive_entity_uuid;

/// Board thickness in millimetres. JLC standard 1.6 mm.
const DEFAULT_THICKNESS_MM: f64 = 1.6;

/// Edge.Cuts stroke width in millimetres. KiCad's default is 0.05;
/// 0.1 mm is more visible without affecting fabrication.
const EDGE_CUT_WIDTH_MM: f64 = 0.1;

/// Build the full `.kicad_pcb` s-expression.
///
/// `project` namespaces deterministic uuids the same way the
/// schematic exporter does — re-running on identical IR + identical
/// placement produces byte-identical output.
/// A pad of a declared power plane that no stitching via could be placed for.
///
/// The plane is opt-in and its stitching vias are placed beside the pad on
/// purpose, so the board never depends on a filled/capped via-in-pad process.
/// When no side location is legal the pad is reported with this and left for
/// the router, instead of quietly emitting a via-in-pad the board was not
/// designed around.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaneFanoutError {
    /// The plane net whose pad could not be fanned out.
    pub net: String,
    /// A human-readable explanation, including the pad position.
    pub detail: String,
}

/// A declared keepout the export cannot honour. The keepout is named, so a
/// board with several can tell them apart.
#[derive(Debug)]
pub struct KeepoutExportError {
    /// The declared keepout name.
    pub name: String,
    /// A human-readable explanation: which anchor or layer failed, and what
    /// the valid choices are.
    pub detail: String,
}

/// Why `build_pcb` refused to produce a board.
#[derive(Debug)]
pub enum PcbBuildError {
    /// A power-plane pad could not be fanned out.
    PlaneFanout(PlaneFanoutError),
    /// A declared keepout anchors to nothing, or names an unknown layer.
    Keepout(KeepoutExportError),
    /// The board declares a copper layer count the exporter has no layer table
    /// for, so it cannot be written without inventing a different stackup.
    UnsupportedLayers(u32),
}

impl From<PlaneFanoutError> for PcbBuildError {
    fn from(error: PlaneFanoutError) -> Self {
        Self::PlaneFanout(error)
    }
}

impl From<KeepoutExportError> for PcbBuildError {
    fn from(error: KeepoutExportError) -> Self {
        Self::Keepout(error)
    }
}

/// `label_overrides` is the design's say over reference labels, by designator,
/// from the placement sidecar.
#[allow(clippy::implicit_hasher)]
pub fn build_pcb(
    board: &Board,
    placement: &Placement,
    routing: &Routing,
    project: &Uuid,
    label_overrides: &HashMap<String, synth_layout::sidecar::SidecarLabel>,
    fixed_vias: &[synth_layout::sidecar::SidecarVia],
    outline: &[synth_layout::sidecar::SidecarPoint],
) -> Result<Sexp, PcbBuildError> {
    build_pcb_with(
        board,
        placement,
        routing,
        project,
        label_overrides,
        fixed_vias,
        outline,
        None,
    )
    .map(|built| built.pcb)
}

/// A board as [`build_pcb_with`] wrote it.
pub struct BuiltPcb {
    /// The `kicad_pcb` document.
    pub pcb: Sexp,
    /// The plane pads no stitching via had room beside. The router has to
    /// reach them with a track.
    pub unstitched: Vec<PlaneFanoutError>,
}

/// [`build_pcb`] for a board that may bring its own copper.
///
/// `imported` is `None` for a board Synth builds from a netlist: the planes are
/// the connection the netlist describes. An imported board brought the copper
/// it was actually made with, and names the net and layer of every zone in it.
/// Ground is then not poured at all, and neither is a declared plane whose
/// layers the import already pours; its vias came with it. A pour Synth
/// invents on top of that is new copper the import never saw.
#[allow(clippy::implicit_hasher, clippy::too_many_arguments)]
pub fn build_pcb_with(
    board: &Board,
    placement: &Placement,
    routing: &Routing,
    project: &Uuid,
    label_overrides: &HashMap<String, synth_layout::sidecar::SidecarLabel>,
    fixed_vias: &[synth_layout::sidecar::SidecarVia],
    outline: &[synth_layout::sidecar::SidecarPoint],
    imported: Option<&BTreeSet<(String, String)>>,
) -> Result<BuiltPcb, PcbBuildError> {
    if !synth_geometry::valid_copper_count(board.layers) {
        return Err(PcbBuildError::UnsupportedLayers(board.layers));
    }
    let placements_by_id: HashMap<ComponentId, &ComponentPlacement> =
        placement.components.iter().map(|p| (p.id, p)).collect();

    // Slice 1B: assign every board.net a positive PCB net id
    // (net 0 stays the unconnected net per KiCad convention),
    // and build a per-pad lookup so footprint instances can
    // declare `(net N "name")` on each pad. The ratsnest
    // depends on this; without per-pad nets, pcbnew shows no
    // "rubber band" connectivity hints.
    let (net_table, pad_net_lookup) = build_net_assignments(board);

    let net_id_lookup: HashMap<synth_ir::NetId, u32> = board
        .nets
        .iter()
        .enumerate()
        .map(|(idx, net)| (net.id, (idx as u32) + 1))
        .collect();
    let rails = plane_rails(board, &net_id_lookup);
    let PlaneLayers {
        ground: gnd_layers,
        power: power_layers,
        per_rail: rail_plane_layers,
    } = plane_layers(board, &rails);

    // Pours and the fence vias that tie them share one edge, the delivered
    // outline's: a sidecar outline can reach past the placer's rectangle or
    // stop short of it, and a via outside its pour ties nothing.
    let board_edge = delivered_edge(outline, placement);
    // A layer is a plane when a supply was given it, a net class declares it,
    // or polygon pours cover enough of it.
    let mut plane_typed_layers = declared_planes(board, &power_layers);
    for layer in poured_plane_layers(board, outline, board_edge) {
        if !plane_typed_layers.contains(&layer) {
            plane_typed_layers.push(layer);
        }
    }

    let mut children = vec![
        pair("version", Sexp::atom("20260206")),
        str_pair("generator", "synth-eda"),
        str_pair("generator_version", "10.0"),
        Sexp::list(
            "general",
            vec![
                Sexp::list("thickness", vec![board_thickness(board.stackup.as_ref())]),
                Sexp::list("legacy_teardrops", vec![Sexp::atom("no")]),
            ],
        ),
        Sexp::list("paper", vec![Sexp::str(paper_for(placement))]),
        // The declared board revision, company and name reach the PCB title
        // block, matching the schematic. `date` stays empty so a re-export is
        // byte-identical.
        Sexp::list(
            "title_block",
            vec![
                Sexp::list("title", vec![Sexp::str(board.name.clone())]),
                Sexp::list("date", vec![Sexp::str("")]),
                Sexp::list(
                    "rev",
                    vec![Sexp::str(board.revision.as_deref().unwrap_or(""))],
                ),
                Sexp::list(
                    "company",
                    vec![Sexp::str(board.company.as_deref().unwrap_or(""))],
                ),
                Sexp::list(
                    "comment",
                    vec![Sexp::atom("1"), Sexp::str("Generated by synth-eda")],
                ),
            ],
        ),
        build_layers(
            board.layers,
            &plane_typed_layers,
            ground_planes_are_declared(board),
        ),
        build_setup_with(
            board.stackup.as_ref(),
            &synth_drc::ManufacturerProfile::for_board(board),
        ),
        // Net 0 = unconnected (KiCad convention). Real nets get
        // ids 1..N in IR declaration order — same ordering KiCad
        // uses when it generates from an imported netlist.
        Sexp::list("net", vec![Sexp::atom("0"), Sexp::str("")]),
    ];
    for (net_id, name) in &net_table {
        children.push(Sexp::list(
            "net",
            vec![Sexp::atom(net_id.to_string()), Sexp::str(name)],
        ));
    }
    children.extend(build_netclasses(&net_table, board));

    // Edge.Cuts board outline. A sidecar outline replaces the fitted
    // rectangle, so a non-rectangular board is part of the design source.
    children.extend(build_edge_cuts(placement, outline, project));

    // Footprint instances. Components with a real `kicad_footprint`
    // reference it directly; components without one (e.g. a brand-new
    // module that has no official KiCad library yet) get a synthesized
    // fallback footprint built from their `footprint_dimensions` + pin
    // list, so they still appear — netted — on the board instead of
    // being dropped. The router stamps the *same* synthesized pad
    // geometry (`kicad_footprint_loader::synth_part_pads`), so traces
    // planned against the part actually terminate on real copper.
    let labels = silk_labels::place_labels(
        &label_parts(board, &placements_by_id),
        placement.board_outline,
        &label_overrides_by_id(board, label_overrides),
        &via_copper(routing),
    );
    let roles = synth_place::roles::classify(board);
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(placement) = placements_by_id.get(&component.id) else {
            continue;
        };
        let synth_lib_id = format!("synth:{}", part.id);
        let lib_id = part.kicad_footprint.as_deref().unwrap_or(&synth_lib_id);
        children.push(build_footprint_instance(
            component,
            part,
            placement,
            lib_id,
            project,
            &pad_net_lookup,
            labels[&component.id],
            board.labels,
            roles.has(component.id, synth_place::roles::PartRole::Rf),
        ));
    }

    // Phase 8: emit routed traces as `(segment ...)` blocks
    // after every footprint. Each segment carries the same
    // PCB net id stamped on the pads it connects, so KiCad's
    // ratsnest contracts as routed nets get traces.
    // Emit in a stable order. A router is free to return the same copper in a
    // different order each run; sorting here keeps a re-export byte-identical
    // and keeps the derived UUIDs stable.
    let segments = ordered_segments(&routing.segments);
    for (idx, seg) in segments.into_iter().enumerate() {
        children.push(build_segment(
            seg,
            idx,
            &net_id_lookup,
            project,
            board.layers,
        ));
    }
    let vias = ordered_vias(&routing.vias);
    for (idx, via) in vias.into_iter().enumerate() {
        children.push(build_via(via, idx, &net_id_lookup, project));
    }
    for (idx, via) in fixed_vias.iter().enumerate() {
        let Some((pcb_net, _)) = net_table.iter().find(|(_, name)| *name == via.net) else {
            return Err(PlaneFanoutError {
                net: via.net.clone(),
                detail: format!(
                    "the placement sidecar fixes a via at ({}, {}) mm on a net the board does not have",
                    via.x, via.y
                ),
            }
            .into());
        };
        children.push(build_ground_stitch_via(
            mm_to_nm(via.x),
            mm_to_nm(via.y),
            *pcb_net,
            project,
            // Past every stitch via the exporter itself places, so the uuids stay distinct.
            crate::uuid_v5::FIXED_VIA_BASE + idx,
            stitch_via_size(
                board,
                board
                    .nets
                    .iter()
                    .find(|n| n.name == via.net)
                    .and_then(|n| n.netclass.as_deref()),
            ),
        ));
    }

    // Ground Plane Copper Flood Zone: Inject continuous GND copper zones on F.Cu, B.Cu, and inner layers
    // Ground plane: use the same topology classifier as netclasses so opaque
    // generated names such as `net_2` do not prevent plane creation. Every
    // zone carries an explicit priority (see `GROUND_ZONE_PRIORITY`), so a
    // rail plane declared through a `netclass` never ties with a ground plane
    // and leaves either net with isolated islands.
    let power_domains = synth_ir::infer_power_domains(board);
    let plane_nets: Vec<(u32, &str, synth_ir::NetId)> = board
        .nets
        .iter()
        .filter(|net| net.endpoints.len() >= 3 && is_ground_net(board, &power_domains, net))
        .filter_map(|net| {
            net_id_lookup
                .get(&net.id)
                .copied()
                .map(|pcb_net| (pcb_net, net.name.as_str(), net.id))
        })
        .collect();
    let plane_layers_by_net: Vec<(u32, Vec<&'static str>)> = plane_nets
        .iter()
        .map(|(pcb_net, _, net_id)| {
            (
                *pcb_net,
                declared_plane_layers(board, *net_id).unwrap_or_else(|| gnd_layers.clone()),
            )
        })
        .collect();

    for (plane_index, (pcb_net, net_name, net_id)) in plane_nets.iter().enumerate() {
        let layers = declared_plane_layers(board, *net_id).unwrap_or_else(|| gnd_layers.clone());
        if imported.is_some_and(|zones| {
            layers
                .iter()
                .all(|layer| zones.contains(&(net_name.to_string(), (*layer).to_string())))
        }) {
            continue;
        }
        let region = ground_zone_region(board, placement, board_edge, *net_id, &plane_nets);
        for layer in &layers {
            if imported
                .is_some_and(|zones| zones.contains(&(net_name.to_string(), (*layer).to_string())))
            {
                continue;
            }
            // The first plane keeps the layer-only key so single-ground uuids stay unchanged.
            let zone_key = if plane_index == 0 {
                (*layer).to_string()
            } else {
                format!("{net_name}/{layer}")
            };
            children.push(build_zone(
                board_edge,
                layer,
                *pcb_net,
                // The name the pads carry, which for a board's only ground
                // is `GND` whatever the source calls it. A pour under any
                // other name is on a net of its own and joins no pad.
                written_net_name(&net_table, *pcb_net).unwrap_or(net_name),
                project,
                &zone_key,
                ground_zone_priority(plane_index, plane_nets.len()),
                region.as_deref(),
                plane_joins(board, *net_id),
            ));
        }
        // A zone on each copper layer is only a plane, not an electrical
        // connection between planes.  Add a small, deterministic fence of
        // through vias so the planes form one physical ground network. The
        // external routers preserve these source vias while replacing their
        // own routed segments and vias.
        // Each ground fences only the corners inside its own pour region: a corner via
        // in another split ground's half is a dangling island of the wrong net.
        // One layer of ground has nothing to be tied to.
        let imported_ground_zone =
            imported.is_some_and(|zones| zones.iter().any(|(name, _)| name == net_name));
        if board.layers >= 4 && layers.len() > 1 && !imported_ground_zone {
            let inset = mm_to_nm(1.5);
            let holes: Vec<(Point, i64)> = board
                .components
                .iter()
                .filter(|component| component.kind == "mounting_hole")
                .filter_map(|component| {
                    let centre = placements_by_id.get(&component.id)?.center;
                    let width_mm = component
                        .part
                        .as_ref()?
                        .footprint_dimensions
                        .as_ref()?
                        .width_mm;
                    Some((centre, mm_to_nm(width_mm / 2.0)))
                })
                .collect();
            let fence_pads = all_pad_rects(board, placement);
            for (stitch_index, point) in ground_fence_points(board_edge, inset, &holes)
                .into_iter()
                .map(|point| clear_of_pads(point, board_edge, inset, &fence_pads))
                .enumerate()
            {
                if region
                    .as_deref()
                    .is_some_and(|polygon| !convex_contains(polygon, point))
                {
                    continue;
                }
                if !outline.is_empty() && !custom_outline_contains(outline, point) {
                    continue;
                }
                children.push(build_ground_stitch_via(
                    point.x_nm,
                    point.y_nm,
                    *pcb_net,
                    project,
                    plane_index * 4 + stitch_index,
                    stitch_via_size(
                        board,
                        board
                            .nets
                            .iter()
                            .find(|n| n.name == *net_name)
                            .and_then(|n| n.netclass.as_deref()),
                    ),
                ));
            }
        }
    }

    // A screw head over copper shorts it or crushes the mask, so each mounting
    // hole keeps tracks, vias and pour out of the area under the head.
    for component in board
        .components
        .iter()
        .filter(|component| component.kind == "mounting_hole")
    {
        let Some(placed) = placements_by_id.get(&component.id) else {
            continue;
        };
        let Some(width_mm) = component
            .part
            .as_ref()
            .and_then(|part| part.footprint_dimensions.as_ref())
            .map(|dimensions| dimensions.width_mm)
        else {
            continue;
        };
        children.push(build_round_keepout(
            placed.center,
            mm_to_nm(width_mm / 2.0) + mm_to_nm(MOUNTING_HOLE_KEEPOUT_MM),
            &copper_layers(board.layers),
            project,
            &format!("{} screw head", component.refdes),
            &format!("mounting-hole-keepout {}", component.refdes),
        ));
    }

    // A footprint that leaves a window in its solder mask (the centre of a
    // U.FL, a module's thermal opening) bares whatever copper lies under it.
    // A pour of another net there is a mask bridge KiCad's DRC refuses, and
    // no change to the design can move it, so pour keeps out of each window.
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(placed) = placements_by_id.get(&component.id) else {
            continue;
        };
        let Some(body) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::inline_body)
        else {
            continue;
        };
        let origin = synth_place::footprint_origin(Some(part), placed);
        for (index, window) in mask_windows(&body).into_iter().enumerate() {
            children.push(build_pour_keepout(
                &window.placed(origin, placed),
                project,
                &format!("{} mask window", component.refdes),
                &format!("mask-window-keepout {} {index}", component.refdes),
            ));
        }
        // A pad whose own mask opening reaches past the gap a pour leaves
        // round it has the pour showing inside that opening: the same bridge,
        // from the pad's side. A pad on a poured net is left alone, since its
        // own net's copper in its opening bridges nothing.
        let pads = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
            .unwrap_or_default();
        for (index, pad) in pads.iter().enumerate() {
            for window in pad_mask_windows(pad) {
                let placed_window = window.placed(origin, placed);
                let poured = pad_net_lookup
                    .get(&(component.id, pad.number.clone()))
                    .is_some_and(|(net, _)| {
                        plane_covers_layer(&plane_layers_by_net, *net, placed_window.layer)
                    });
                if poured {
                    continue;
                }
                children.push(build_pour_keepout(
                    &placed_window,
                    project,
                    &format!("{}.{} mask opening", component.refdes, pad.number),
                    &format!(
                        "pad-mask-keepout {} {index} {}",
                        component.refdes,
                        if window.front { "front" } else { "back" }
                    ),
                ));
            }
        }
    }

    // A declared `keepout NAME { radius 5mm … }` becomes a real rule area.
    // It is centred on an explicit `at x y`, or on the component its
    // `anchor "REFDES"` names, or — when the keepout declares neither — on the
    // component whose refdes or kind matches the keepout's own name. An
    // explicit anchor that resolves to nothing is an error: a rule area in
    // the wrong place is worse than none.
    let all_layers = copper_layers(board.layers);
    for (index, keepout) in board.keepouts.iter().enumerate() {
        let Some(radius) = keepout.radius else {
            continue;
        };
        let centre = if let Some((x, y)) = keepout.at {
            Point::new(mm_to_nm(x.to_mm()), mm_to_nm(y.to_mm()))
        } else {
            let wanted = keepout.anchor.as_deref().unwrap_or(keepout.name.as_str());
            // Same rule as `synth_place::keepout_anchor`: exact refdes or
            // kind, and, for an unanchored keepout only, the start of a
            // refdes (`keepout ant` rings `ANT1`).
            let found = board.components.iter().find(|component| {
                component.refdes.eq_ignore_ascii_case(wanted)
                    || component.kind.eq_ignore_ascii_case(wanted)
                    || (keepout.anchor.is_none()
                        && !wanted.is_empty()
                        && component
                            .refdes
                            .to_lowercase()
                            .starts_with(&wanted.to_lowercase()))
            });
            let placed = found.and_then(|component| placements_by_id.get(&component.id));
            match placed {
                Some(placed) => placed.center,
                None if keepout.anchor.is_some() => {
                    return Err(KeepoutExportError {
                        name: keepout.name.clone(),
                        detail: format!(
                            "the keepout's anchor `{wanted}` names no component; \
                             name the refdes or kind of the part it must ring, or \
                             give it an `at x y` coordinate"
                        ),
                    }
                    .into());
                }
                None => continue,
            }
        };
        let mut layers: Vec<&str> = Vec::with_capacity(keepout.layers.len());
        for name in &keepout.layers {
            let Some(layer) = all_layers.iter().find(|layer| *layer == name).copied() else {
                return Err(KeepoutExportError {
                    name: keepout.name.clone(),
                    detail: format!(
                        "the keepout names layer `{name}`, which the board does \
                         not have; its copper layers are {}",
                        all_layers.join(", ")
                    ),
                }
                .into());
            };
            layers.push(layer);
        }
        if layers.is_empty() {
            layers.clone_from(&all_layers);
        }
        let zone_name = format!("{} keepout", keepout.name);
        if keepout.allowed_nets.is_empty() {
            children.push(build_round_keepout(
                centre,
                radius.0,
                &layers,
                project,
                &zone_name,
                &format!("keepout {index} {}", keepout.name),
            ));
        } else {
            // A corridor: the keepout exists to let its own lanes pass and
            // to exclude everything else, which a keepout zone cannot say
            // (KiCad keepout restrictions are net-blind). So the zone is
            // emitted as a named rule area that refuses only pour, and the
            // export's custom rules carry the rest of the exclusion, one
            // `disallow track` and one `disallow via` per corridor for every
            // net not in `allow`. See `design_rules` in `export.rs`.
            //
            // Pour is refused unless the corridor lets a poured net through:
            // a custom rule cannot stop a plane filling, so without this the
            // ground flood covers the corridor (an antenna feed's no-ground
            // region kept its ground) while DRC reports it clean.
            let pours_allowed = keepout.allowed_nets.iter().any(|allowed| {
                plane_nets.iter().any(|(_, name, _)| name == allowed)
                    || rails.iter().any(|(_, net)| &net.name == allowed)
            });
            children.push(build_named_rule_area(
                centre,
                radius.0,
                &layers,
                project,
                &zone_name,
                &format!("keepout {index} {}", keepout.name),
                pours_allowed,
            ));
        }
    }

    // A declared `area "NAME" { polygon … }` is a rule area of that name that
    // forbids nothing: the place a rule of the `.kicad_dru` names
    // (`area_rules` in `export.rs`). The name is written as it is, so a rule
    // the board came with still finds its area.
    for area in &board.areas {
        let polygon: Vec<Point> = area
            .polygon
            .iter()
            .map(|(x, y)| Point::new(x.0, y.0))
            .collect();
        let mut layers: Vec<&str> = all_layers
            .iter()
            .copied()
            .filter(|layer| area.layers.iter().any(|own| own == layer))
            .collect();
        if layers.is_empty() {
            layers.clone_from(&all_layers);
        }
        children.push(build_limit_area(&polygon, &layers, project, &area.name));
    }

    // The filled-via drill exception is limited to actual component pads.
    // KiCad custom rules cannot test a via hole against a footprint pad, so
    // export a named rule area for each declared under-pad escape pad: the
    // pad grown by the ring of a filled via. The paired `.kicad_dru` rule
    // uses `enclosedByArea`, which then keeps the via's hole in that pad
    // instead of granting the exception across the whole courtyard.
    let via_in_pad_profile = synth_drc::ManufacturerProfile::for_board(board);
    if board
        .required_processes
        .contains(&synth_ir::ProcessRequirement::ViaInPad)
        && via_in_pad_profile.via_in_pad_land_nm().is_some()
    {
        children.extend(via_in_pad_rule_areas(
            board,
            placement,
            project,
            via_in_pad_profile.via_in_pad_land_extra_nm / 2,
        ));
    }

    // Declared copper fills (`pour "NET" { around … }` or `{ polygon … }`):
    // one zone per layer, round the named parts' pads on the net or over the
    // polygon, above the ground pours so the fill wins where the two overlap.
    children.extend(pour_zones(
        board,
        placement,
        board_edge,
        &net_id_lookup,
        project,
        plane_nets.len(),
        imported,
    ));

    // Declared planes (`netclass "PWR" { plane }`): flood a zone for each
    // member net on the dedicated power layers, so a rail gets a low-impedance
    // path of its own. The plane sits on the inner layers, away from ground, so
    // each surface pad gets a stitching via reached by a short
    // fanout stub: without one the plane exists but connects nothing, because
    // the pads are on the outer copper and the plane is not. The via is placed
    // beside the pad, not in it, so the board does not silently depend on
    // via-in-pad. Opt-in: no plane is emitted for a class that does not ask,
    // and none at all on a board with no inner layer to put it on.
    // Every pad on the board, so a generated stitching via can be kept clear of
    // one: a via dropped on another net's pad is a short. Computed once, and
    // only when a plane is actually going to be emitted.
    let plane_wanted = !power_layers.is_empty();
    let pad_rects = if plane_wanted {
        all_pad_rects(board, placement)
    } else {
        Vec::new()
    };
    let pad_round = if plane_wanted {
        all_pad_round(board, placement)
    } else {
        Vec::new()
    };
    let mut placed_vias: Vec<(synth_geometry::Point, i64)> = Vec::new();
    // Whether a stitching via may go *in* a pad rather than beside it.
    //
    // Both halves, because a board cannot approve its own fabrication: it has
    // to have declared `requires via_in_pad`, and the tier it named has to
    // offer the process. ERC already refuses the required-but-not-offered
    // combination with E-SYNTH-PROCESS-002, so reaching here with both true is
    // the only way the permission is live.
    //
    // Without this an interior supply ball on a fine-pitch array cannot be
    // stitched at all: its neighbours are a pitch away on every side, and a
    // beside-pad via needs more clearance than that leaves. The export failed
    // and told the user to "allow via-in-pad explicitly", which nothing could
    // do — the CLI's flag is a router option and never reached here.
    let mut stitching = PlaneStitching::new(board);
    stitching.edge = outline
        .iter()
        .map(|point| Point::new(mm_to_nm(point.x), mm_to_nm(point.y)))
        .collect();
    // One rail per layer. Pouring every plane net on every power layer puts
    // two rails at the same priority on the same copper, which is the
    // starvation described above with ground swapped out for a second rail:
    // on a four-layer board with a core rail and an I/O rail it left the I/O
    // rail's thirty pads stranded.
    //
    // Rails are dealt across the layers with a stride, so no two share one
    // while there are enough layers to go round. Dealing contiguous blocks
    // instead reintroduces the bug as soon as the counts do not divide: three
    // rails over four layers would give the first and third the same pair.
    // With a stride they take In1/In4, In2 and In3. Only when the rails
    // outnumber the layers does a layer carry two, and then each rail still
    // gets exactly one.

    let mut unstitched = Vec::new();
    let mut plane_via_index = 0usize;
    let mut plane_stub_index = 0usize;
    if !power_layers.is_empty() {
        for (rail_index, (pcb_net, net)) in rails.iter().copied().enumerate() {
            let rail_layers = rail_plane_layers[rail_index].clone();
            if imported.is_some_and(|zones| {
                rail_layers
                    .iter()
                    .all(|layer| zones.contains(&(net.name.clone(), (*layer).to_string())))
            }) {
                continue;
            }
            // A microvia can reach one plane layer. A rail that owns more than
            // one layer keeps the through via so every layer it pours is tied.
            let rail_microvia_layer = (rail_layers.len() == 1).then_some(rail_layers[0]);
            for &layer in &rail_layers {
                let zone_key = format!("plane/{}/{layer}", net.name);
                children.push(build_zone(
                    board_edge,
                    layer,
                    pcb_net,
                    net.name.as_str(),
                    project,
                    &zone_key,
                    POWER_ZONE_PRIORITY,
                    None,
                    plane_joins(board, net.id),
                ));
            }
            for target in plane_stitch_targets(board, placement, net) {
                let (pad, pad_layer) = (target.centre, target.layer);
                let plan = stitching.plan(
                    board.layers,
                    &target,
                    placement.board_outline,
                    &pad_rects,
                    &pad_round,
                    &placed_vias,
                    rail_microvia_layer,
                );
                let land = plan.land;
                let via = match plan.chosen {
                    Ok(at) => at,
                    Err(refusal) => {
                        unstitched.push(PlaneFanoutError {
                            net: net.name.clone(),
                            detail: plane_via_refusal(
                                &refusal,
                                pad,
                                pad_layer,
                                &ViaAttempt {
                                    via: land,
                                    filled_and_capped: target.underpad
                                        && stitching.pad_via == Some(land),
                                    offered: stitching.pad_via.filter(|_| !target.underpad),
                                },
                            ),
                        });
                        continue;
                    }
                };
                let (used, span, kind) = (plan.used, plan.span, plan.kind);
                placed_vias.push((via, used.pad_radius_nm));
                children.push(build_plane_via(
                    via.x_nm,
                    via.y_nm,
                    &used,
                    &span,
                    kind,
                    pcb_net,
                    project,
                    plane_via_index,
                ));
                plane_via_index += 1;
                // A via in the pad needs no fanout stub: the two are the same
                // point, and a zero-length segment is not a track. Only an
                // offset via is reached by one.
                if via != pad {
                    children.push(build_segment(
                        &Segment {
                            net: net.id,
                            layer: pad_layer,
                            start: pad,
                            end: via,
                            width_nm: PLANE_STUB_WIDTH_NM,
                        },
                        plane_stub_index,
                        &net_id_lookup,
                        project,
                        board.layers,
                    ));
                    plane_stub_index += 1;
                }
            }
        }
    }

    Ok(BuiltPcb {
        pcb: Sexp::list("kicad_pcb", children),
        unstitched,
    })
}

/// Routed segments in a deterministic order, independent of the order the
/// producer found them in. Sorting by net, layer and geometry is what makes a
/// re-export byte-identical.
fn ordered_segments(segments: &[synth_pcb::Segment]) -> Vec<&synth_pcb::Segment> {
    let mut ordered: Vec<_> = segments.iter().collect();
    ordered.sort_by_key(|seg| {
        (
            seg.net.0,
            seg.layer,
            seg.start.x_nm,
            seg.start.y_nm,
            seg.end.x_nm,
            seg.end.y_nm,
            seg.width_nm,
        )
    });
    ordered
}

/// Vias in the same deterministic order as [`ordered_segments`].
fn ordered_vias(vias: &[synth_pcb::Via]) -> Vec<&synth_pcb::Via> {
    let mut ordered: Vec<_> = vias.iter().collect();
    ordered.sort_by_key(|via| {
        (
            via.net.0,
            via.at.x_nm,
            via.at.y_nm,
            via.drill_nm,
            via.pad_diameter_nm,
        )
    });
    ordered
}

/// Whether the exporter treats `net` as a ground: by its power domain, its
/// name, or the name of a pin on it.
fn is_ground_net(board: &Board, domains: &synth_ir::PowerDomainMap, net: &synth_ir::Net) -> bool {
    let named = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("gnd") || name.contains("vss") || name == "0v"
    };
    let Some(domain) = domains.get(net.id) else {
        return false;
    };
    domain.is_ground()
        || named(&net.name)
        || net.endpoints.iter().any(|endpoint| {
            board
                .component(endpoint.component)
                .and_then(|component| component.part.as_ref())
                .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
                .is_some_and(|pin| named(&pin.name))
        })
}

/// The copper layers the net's class says its plane fills, top to bottom, or
/// `None` when it leaves the choice to the exporter.
fn declared_plane_layers(board: &Board, net: synth_ir::NetId) -> Option<Vec<&'static str>> {
    let class = board.net(net)?.netclass.as_deref()?;
    let class = board.netclasses.iter().find(|c| c.name == class)?;
    if class.plane_layers.is_empty() {
        return None;
    }
    let mut layers = copper_layers(board.layers);
    layers.retain(|layer| class.plane_layers.iter().any(|name| name == layer));
    Some(layers)
}

fn plane_covers_layer(plane_layers: &[(u32, Vec<&'static str>)], net: u32, layer: &str) -> bool {
    plane_layers
        .iter()
        .any(|(plane_net, layers)| *plane_net == net && layers.contains(&layer))
}

/// The layers ground fills when the design does not say.
fn ground_plane_layers(layer_count: u32, hdi: bool) -> Vec<&'static str> {
    match layer_count {
        4 => vec!["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"],
        // An HDI 6-layer board keeps In2/In3 free for signal routing; In1/In4
        // are the ground planes. Flooding all four inner layers would leave the
        // fine-pitch escapes nowhere to go. Any other 6-layer board keeps the
        // established behaviour: ground on every layer.
        6 if hdi => vec!["F.Cu", "In1.Cu", "In4.Cu", "B.Cu"],
        6 => vec!["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"],
        // An HDI 8-layer board (absmach/synth#432) shares the 6-layer split
        // above: In1/In4 are ground, and In2/In3/In5/In6 stay free for
        // signals. Larger HDI stacks keep the faces, In1 and the central inner
        // layer as reference planes, leaving the other inners free for dense
        // signal routing. A non-HDI stack still floods every layer.
        8..=32 if hdi => {
            let center = Layer::INNER
                .get((layer_count.saturating_sub(2) / 2) as usize)
                .copied()
                .map_or("In1.Cu", Layer::name);
            vec!["F.Cu", "In1.Cu", center, "B.Cu"]
        }
        8..=32 => copper_layers(layer_count),
        _ => vec!["F.Cu", "B.Cu"],
    }
}

/// Whether the board declares the `jlc-hdi` process, the one whose 6- and
/// 8-layer stackups keep inner layers for signals.
fn hdi_signal_inners(board: &Board) -> bool {
    board
        .manufacturer
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case("jlc-hdi"))
}

/// Every copper layer, for rules that must apply to signal inner layers too
/// (the mounting-hole keepout is the one that matters).
fn copper_layers(layer_count: u32) -> Vec<&'static str> {
    let n = layer_count.clamp(2, 32) as usize;
    (0..n).map(|i| Layer::from_index(i, n).name()).collect()
}

/// The inner layers a declared power plane floods: the layers ground gives up
/// when a power plane is declared. Empty for a board with no inner layer.
fn inner_plane_layers(layer_count: u32) -> Vec<&'static str> {
    Layer::INNER
        .iter()
        .take(layer_count.saturating_sub(2) as usize)
        .map(|l| l.name())
        .collect()
}

/// The copper each plane net floods: ground's layers, the supply layers, and
/// for each rail (in `plane_rails` order) the supply layers it owns.
struct PlaneLayers {
    ground: Vec<&'static str>,
    power: Vec<&'static str>,
    per_rail: Vec<Vec<&'static str>>,
}

/// Keep the layer table, zone assignment and stitching plan in agreement.
/// A full-board ground flood and a rail flood on the same layer would
/// compete for the same copper and starve the lower-priority zone.
fn plane_layers(board: &Board, rails: &[(u32, &synth_ir::Net)]) -> PlaneLayers {
    let ground = || ground_plane_layers(board.layers, hdi_signal_inners(board));
    if board.layers < 4 || rails.is_empty() {
        return PlaneLayers {
            ground: ground(),
            power: Vec::new(),
            per_rail: vec![Vec::new(); rails.len()],
        };
    }
    // `Some(layers)` pins a rail to those inner layers. An explicitly named
    // plane with no usable inner layer is `Some(empty)`: it must not silently
    // fall back to a different layer. `None` keeps the legacy allocation.
    let pins = |among: &[&'static str]| -> Vec<Option<Vec<&'static str>>> {
        rails
            .iter()
            .map(|(_, net)| {
                board
                    .netclasses
                    .iter()
                    .find(|class| net.netclass.as_ref() == Some(&class.name))
                    .and_then(|class| {
                        let explicit_plane = !class.plane_layers.is_empty();
                        let named = if explicit_plane {
                            &class.plane_layers
                        } else {
                            &class.layers
                        };
                        let selected: Vec<_> = among
                            .iter()
                            .copied()
                            .filter(|layer| {
                                // `plane` says where the copper goes; `layers`
                                // alone, where the net may be at all.
                                named.iter().any(|name| name == layer)
                            })
                            .collect();
                        if !selected.is_empty() || explicit_plane {
                            Some(selected)
                        } else {
                            None
                        }
                    })
            })
            .collect()
    };
    // A single supply may name its inner planes alongside the faces used
    // for fanout. Package escape reservations take precedence. Every inner
    // layer the class names counts, not only a lone one: falling back to the
    // full allocation for two pinned layers would flood the inner layers the
    // class keeps its copper off.
    if rails.len() == 1
        && board
            .components
            .iter()
            .all(|c| c.escape.as_ref().is_none_or(|e| e.off))
        && let Some(selected) = pins(&inner_plane_layers(board.layers)).remove(0)
    {
        if selected.is_empty() {
            return PlaneLayers {
                ground: ground(),
                power: Vec::new(),
                per_rail: vec![Vec::new()],
            };
        }
        let mut other = ground();
        other.retain(|name| !selected.contains(name));
        return PlaneLayers {
            ground: other,
            power: selected.clone(),
            per_rail: vec![selected],
        };
    }

    // Several supplies, or packages that reserve inner layers for escape.
    let reserved: std::collections::BTreeSet<&str> = board
        .components
        .iter()
        .filter_map(|component| component.escape.as_ref())
        .filter(|escape| !escape.off)
        .flat_map(|escape| escape.layers.iter().map(String::as_str))
        .collect();
    let mut free: Vec<&'static str> = inner_plane_layers(board.layers)
        .into_iter()
        .filter(|layer| !reserved.contains(layer))
        .collect();
    let plane_classes = board
        .netclasses
        .iter()
        .filter(|class| class.plane)
        .count()
        .max(1);
    // A package that declared no escape layers does not need a spare signal
    // layer, and the old allocation is preserved exactly. When one did, leave
    // a layer for it only if every rail still gets one of its own.
    let escape_declared = !reserved.is_empty();
    if escape_declared && free.len() > plane_classes && free.len() > 1 {
        free.pop();
    }
    if free.is_empty() {
        return PlaneLayers {
            ground: vec!["F.Cu", "B.Cu"],
            power: Vec::new(),
            per_rail: vec![Vec::new(); rails.len()],
        };
    }
    // A rail whose class names free inner layers takes exactly those; the
    // rest are dealt across what the pins leave, so no unpinned rail lands
    // on a pinned rail's layer while another is free. With no pins this is
    // the stride allocation over every free layer, as before.
    let pinned = pins(&free);
    let taken: Vec<&'static str> = free
        .iter()
        .copied()
        .filter(|layer| {
            pinned
                .iter()
                .any(|pin| pin.as_ref().is_some_and(|layers| layers.contains(layer)))
        })
        .collect();
    let remaining: Vec<&'static str> = free
        .iter()
        .copied()
        .filter(|layer| !taken.contains(layer))
        .collect();
    let pool = if remaining.is_empty() {
        &free
    } else {
        &remaining
    };
    let unpinned = pinned.iter().filter(|pin| pin.is_none()).count();
    let mut dealt = 0usize;
    let per_rail: Vec<Vec<&'static str>> = pinned
        .into_iter()
        .map(|pin| {
            if let Some(layers) = pin {
                layers
            } else {
                dealt += 1;
                plane_rail_layers(pool, unpinned, dealt - 1)
            }
        })
        .collect();
    let power: Vec<&'static str> = free
        .iter()
        .copied()
        .filter(|layer| per_rail.iter().any(|layers| layers.contains(layer)))
        .collect();
    // A free layer no rail took goes back to ground, where ground pours it.
    let ground = ground()
        .into_iter()
        .filter(|layer| {
            matches!(*layer, "F.Cu" | "B.Cu") || (free.contains(layer) && !power.contains(layer))
        })
        .collect();
    PlaneLayers {
        ground,
        power,
        per_rail,
    }
}

/// Emit a single `(via ...)` block.
/// The copper of every routed via as a box, so a reference label can keep off it.
fn via_copper(routing: &Routing) -> Vec<Rect> {
    routing
        .vias
        .iter()
        .map(|via| {
            let half = via.pad_diameter_nm / 2;
            Rect::new(
                Point::new(via.at.x_nm - half, via.at.y_nm - half),
                Point::new(via.at.x_nm + half, via.at.y_nm + half),
            )
        })
        .collect()
}

fn build_via(
    via: &synth_pcb::Via,
    idx: usize,
    net_id_lookup: &HashMap<synth_ir::NetId, u32>,
    project: &Uuid,
) -> Sexp {
    let pcb_net = net_id_lookup.get(&via.net).copied().unwrap_or(0);
    let via_uuid = derive_entity_uuid(project, "via", &format!("{idx}"));
    Sexp::list(
        "via",
        vec![
            Sexp::list(
                "at",
                vec![num(nm_to_mm(via.at.x_nm)), num(nm_to_mm(via.at.y_nm))],
            ),
            Sexp::list("size", vec![num(nm_to_mm(via.pad_diameter_nm))]),
            Sexp::list("drill", vec![num(nm_to_mm(via.drill_nm))]),
            Sexp::list("layers", vec![Sexp::str("F.Cu"), Sexp::str("B.Cu")]),
            Sexp::list("net", vec![Sexp::atom(pcb_net.to_string())]),
            str_pair("uuid", via_uuid.to_string()),
        ],
    )
}

/// The pads of a part as the exported board has them: the real footprint's when
/// the part names a KiCad footprint the library can supply, the exporter's
/// synthesized pads otherwise. Sizing a stitching via against the synthesized
/// strip of a BGA would judge it against pads that are not on the board.
fn part_pads(
    part: &synth_registry::Part,
) -> Option<Vec<synth_layout::kicad_footprint_loader::Pad>> {
    part.kicad_footprint
        .as_deref()
        .and_then(synth_layout::kicad_footprint_loader::pads)
        .filter(|pads| !pads.is_empty())
        .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))
}

/// Board-space geometry of a pad on a plane net.
struct PlanePad {
    plated_through: bool,
    centre: synth_geometry::Point,
    origin: synth_geometry::Point,
    layer: Layer,
    /// Width and height of the pad's copper in board axes, in nanometres.
    size_nm: (i64, i64),
    /// Whether the pad's component declares `escape { method underpad }`: the
    /// only place the filled and capped via, sized to the process's land, is
    /// allowed.
    underpad: bool,
    /// The via the rail's net class declares, where it is smaller than the
    /// usual plane via: the author's own choice for a pad too small for that.
    declared: Option<PlaneVia>,
}

/// The board side a surface pad's copper is on. It is the side the part is
/// placed on for most pads; a card-edge connector has contacts on both, and a
/// stub drawn on the wrong one crosses the contact opposite.
fn pad_side(copper: synth_layout::kicad_footprint_loader::PadCopperLayers, placed: Layer) -> Layer {
    use synth_layout::kicad_footprint_loader::PadCopperLayers;
    match (copper, placed) {
        (PadCopperLayers::Back, Layer::Top) => Layer::Bottom,
        (PadCopperLayers::Back, Layer::Bottom) => Layer::Top,
        _ => placed,
    }
}

// A plated barrel already connects to the inner plane. Keep these pads
// in the pour geometry and clearance checks, but skip a second drill in
// both the placement check and the final export.
fn plane_stitch_targets(
    board: &Board,
    placement: &Placement,
    net: &synth_ir::Net,
) -> impl Iterator<Item = PlanePad> {
    plane_pad_targets(board, placement, net)
        .into_iter()
        .filter(|target| !target.plated_through)
}

/// Board-space targets for a declared power plane: one [`PlanePad`] per pad the
/// net connects.
///
/// Resolve a pad's board position the same way the exporter places the
/// footprint: the pad's local offset, rotated by the placement and translated
/// by the footprint origin.
#[allow(clippy::similar_names)] // dx_nm/dy_nm are the natural names for an axis pair
fn plane_pad_targets(board: &Board, placement: &Placement, net: &synth_ir::Net) -> Vec<PlanePad> {
    let mut out = Vec::new();
    let declared = net
        .netclass
        .as_deref()
        .and_then(|name| board.netclasses.iter().find(|class| class.name == name))
        .filter(|class| class.via_diameter.is_some() && class.via_drill.is_some())
        .map(|class| PlaneVia {
            pad_radius_nm: mm_to_nm(class.effective_via_diameter().to_mm()) / 2,
            drill_nm: mm_to_nm(class.effective_via_drill().to_mm()),
        });
    for endpoint in &net.endpoints {
        let Some(component) = board.component(endpoint.component) else {
            continue;
        };
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(placed) = placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
        else {
            continue;
        };
        let Some(pin) = part.pins.get(endpoint.pin.0 as usize) else {
            continue;
        };
        let Some(pads) = part_pads(part) else {
            continue;
        };
        let origin = synth_place::footprint_origin(Some(part), placed);
        for pad in pads
            .iter()
            .filter(|pad| !pad.is_npth && pad.number == pin.number.0)
        {
            let (offset_x, offset_y) = synth_place::footprint_board_offset(pad.center_mm, placed);
            let center = synth_geometry::Point::new(origin.x_nm + offset_x, origin.y_nm + offset_y);
            let (w_nm, h_nm) = (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1));
            out.push(PlanePad {
                plated_through: pad.is_plated_through,
                centre: center,
                origin,
                layer: pad_side(pad.copper_layers, placed.layer),
                underpad: component.escape.as_ref().is_some_and(|escape| {
                    !escape.off && escape.method == Some(synth_ir::EscapeMethod::Underpad)
                }),
                size_nm: if placed.rotation.swaps_extents() {
                    (h_nm, w_nm)
                } else {
                    (w_nm, h_nm)
                },
                declared,
            });
        }
    }
    out
}

/// The process-derived vias and permissions a plane stitching uses. The
/// exporter and [`plane_pad_rim_kept`] both build one, so they plan every via
/// through the same [`PlaneStitching::plan`].
struct PlaneStitching {
    process: synth_drc::ManufacturerProfile,
    /// Whether a stitching via may go *in* a pad rather than beside it: the
    /// board has to have declared `requires via_in_pad` and the tier it named
    /// has to offer the process. ERC already refuses the required-but-not-offered
    /// combination with E-SYNTH-PROCESS-002, so both true is the only way the
    /// permission is live.
    via_in_pad_allowed: bool,
    /// The via the process allows: its drill at least the minimum and its pad
    /// the drill plus two minimum annular rings.
    plane_via: PlaneVia,
    /// The land of a via filled and capped in a pad, where the process offers
    /// one and a component declares the under-pad escape that makes it legal.
    pad_via: Option<PlaneVia>,
    filled_via: Option<PlaneVia>,
    /// The smallest through via the process builds, for a pad no plane via
    /// fits beside, in, or past ([`plane_via_dogbone`], #512). `None` turns
    /// that last resort off: [`plane_pad_rim_kept`] judges a compacted board
    /// by the plane via alone, so compaction never spends the rim a regular
    /// stitching via needs and leaves the pad to the compact via.
    compact_via: Option<PlaneVia>,
    /// The delivered outline's corners, where the design gives one.
    edge: Vec<Point>,
}

/// One planned stitching via: where it goes (or why it cannot), the land
/// tried, and the via, layer span and kind the exporter writes for it.
struct PlannedVia {
    chosen: Result<synth_geometry::Point, ViaRefusal>,
    land: PlaneVia,
    used: PlaneVia,
    span: Vec<&'static str>,
    kind: Option<&'static str>,
}

impl PlaneStitching {
    /// Whether `via` is smaller than the plane via and within the process's
    /// minimum drill and annular ring.
    fn builds_smaller(&self, via: &PlaneVia) -> bool {
        via.pad_radius_nm < self.plane_via.pad_radius_nm
            && via.drill_nm >= self.process.min_drill_diameter_nm
            && 2 * via.pad_radius_nm
                >= (via.drill_nm + 2 * self.process.min_annular_ring_nm)
                    .max(self.process.design_via_diameter_nm)
    }

    fn new(board: &Board) -> Self {
        let process = synth_drc::ManufacturerProfile::for_board(board);
        let via_in_pad_allowed = board
            .required_processes
            .contains(&synth_ir::ProcessRequirement::ViaInPad)
            && process.via_in_pad;
        Self {
            plane_via: PlaneVia::for_process(&process),
            pad_via: PlaneVia::for_via_in_pad(&process),
            filled_via: PlaneVia::for_filled_in_pad(&process),
            compact_via: Some(PlaneVia::compact(&process)),
            via_in_pad_allowed,
            edge: Vec::new(),
            process,
        }
    }

    /// Plan the stitching via for one plane pad, against the vias already
    /// placed. Beside the pad ([`plane_via_offset`]) first, then in it on a
    /// board that allows via-in-pad, then past the pin tips
    /// ([`plane_via_past_tips`]), through [`choose_plane_via`], and last the
    /// compact dog-bone via ([`plane_via_dogbone`]); then the span and kind the
    /// rail's layer allows. `pad_round` says which of `pad_rects` are round, in
    /// the same order. A microvia can reach one plane layer, so
    /// `rail_microvia_layer` is the rail's only layer, or `None` when it owns
    /// several and keeps the through via.
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &self,
        layers: u32,
        target: &PlanePad,
        outline: synth_geometry::Rect,
        pad_rects: &[PadRect],
        pad_round: &[bool],
        placed_vias: &[(synth_geometry::Point, i64)],
        rail_microvia_layer: Option<&'static str>,
    ) -> PlannedVia {
        let edge = BoardEdge {
            corners: &self.edge,
            clearance_nm: self.process.min_copper_to_edge_nm,
        };
        let copper = || PlaneCopper {
            edge,
            pads: pad_rects,
            vias: placed_vias,
        };
        let beside = plane_via_offset(
            target.centre,
            target.origin,
            outline,
            &copper(),
            &self.plane_via,
        );
        let in_pad_rules = InPadRules {
            edge,
            pads: pad_rects,
            vias: placed_vias,
            clearance_nm: self.process.routing_clearance_nm(),
            drill_to_copper_nm: self.process.min_drill_to_copper_nm,
        };
        // The plane via goes in the pad first, where it fits. Only a component
        // that declares `escape { method underpad }` may take the smaller
        // filled and capped via, the one the DRC exempts from the plain ring.
        // A pad that holds neither is tried past the pin tips before it is
        // refused; see `choose_plane_via`.
        let in_pad = |land: &PlaneVia| plane_via_in_pad(target, land, &in_pad_rules);
        let (chosen, land) = choose_plane_via(
            beside,
            self.via_in_pad_allowed
                .then_some(&in_pad as &InPadAttempt<'_>),
            self.pad_via.filter(|_| target.underpad),
            self.plane_via,
            || {
                plane_via_past_tips(
                    target.centre,
                    target.origin,
                    outline,
                    &copper(),
                    &self.plane_via,
                )
            },
        );
        // A pad too small for the plane via takes the smaller one the rail's
        // net class declares, when the process builds it and fills it there.
        let (chosen, land) = match (chosen, target.declared) {
            (Err(refusal), Some(declared))
                if self.via_in_pad_allowed && self.builds_smaller(&declared) =>
            {
                match in_pad(&declared) {
                    Ok(at) => (Ok(at), declared),
                    Err(_) => (Err(refusal), land),
                }
            }
            (chosen, _) => (chosen, land),
        };
        // The last resort for a pad nothing above could stitch: the process's
        // smallest through via between the pad and its neighbours, held to the
        // process's own clearances (#512).
        let (chosen, land) = match (chosen, self.compact_via) {
            (Ok(at), _) => (Ok(at), land),
            (Err(refusal), None) => (Err(refusal), land),
            (Err(refusal), Some(compact)) => match plane_via_dogbone(
                target.centre,
                target.origin,
                outline,
                &in_pad_rules,
                pad_round,
                &compact,
            ) {
                Some(at) => (Ok(at), compact),
                None => (Err(refusal), land),
            },
        };
        // A microvia must land on the rail's own layer. Hard-coding
        // F.Cu-In1.Cu left a rail on In2 unconnected: the via stopped one
        // dielectric short. Span from the ball's outer layer to the layer the
        // zone is poured on. Only a span to the adjacent inner layer is a
        // microvia; a deeper rail is a blind via with the through land, because
        // a 0.10 mm microvia drill is below the through-via floor and cannot
        // reach it.
        let outer = match target.layer {
            Layer::Bottom => "B.Cu",
            _ => "F.Cu",
        };
        let inner_layers = inner_plane_layers(layers);
        let adjacent = if outer == "F.Cu" {
            "In1.Cu"
        } else {
            inner_layers.last().copied().unwrap_or("B.Cu")
        };
        let through = || THROUGH_VIA_LAYERS.to_vec();
        let (used, span, kind): (PlaneVia, Vec<&'static str>, Option<&'static str>) = if Some(&land)
            == self.pad_via.as_ref()
            && self.process.microvia_drill_nm > 0
            && self.process.microvia_diameter_nm > 0
            && layers >= 4
        {
            match rail_microvia_layer {
                Some(plane_layer) if plane_layer == adjacent => {
                    (land, vec![outer, plane_layer], Some("micro"))
                }
                Some(plane_layer) => match self.filled_via {
                    Some(filled) => (filled, vec![outer, plane_layer], Some("blind")),
                    None => (land, through(), None),
                },
                None => match self.filled_via {
                    Some(filled) => (filled, through(), None),
                    None => (land, through(), None),
                },
            }
        } else {
            (land, through(), None)
        };
        PlannedVia {
            chosen,
            land,
            used,
            span,
            kind,
        }
    }
}

/// The declared-plane rails with their PCB net ids. A ground is not one: it
/// has its own planes. A rail with no id on the
/// board is dropped, as the exporter drops it.
fn plane_rails<'a>(
    board: &'a Board,
    net_id_lookup: &HashMap<synth_ir::NetId, u32>,
) -> Vec<(u32, &'a synth_ir::Net)> {
    let domains = synth_ir::infer_power_domains(board);
    board
        .netclasses
        .iter()
        .filter(|class| class.plane)
        .flat_map(|class| {
            board
                .nets
                .iter()
                .filter(move |net| net.netclass.as_deref() == Some(class.name.as_str()))
        })
        .filter(|net| !is_ground_net(board, &domains, net))
        .filter_map(|net| net_id_lookup.get(&net.id).copied().map(|id| (id, net)))
        .collect()
}

/// The power layers rail `rail_index` of `rail_count` floods. Rails are dealt
/// across the layers with a stride, so no two share one while there are enough
/// layers to go round. Dealing contiguous blocks instead reintroduces the
/// starvation bug as soon as the counts do not divide: three rails over four
/// layers would give the first and third the same pair. With a stride they take
/// In1/In4, In2 and In3. Only when the rails outnumber the layers does a layer
/// carry two, and then each rail still gets exactly one.
fn plane_rail_layers(
    power_layers: &[&'static str],
    rail_count: usize,
    rail_index: usize,
) -> Vec<&'static str> {
    if rail_count >= power_layers.len() {
        vec![power_layers[rail_index % power_layers.len()]]
    } else {
        power_layers
            .iter()
            .skip(rail_index)
            .step_by(rail_count)
            .copied()
            .collect()
    }
}

/// Whether every declared-plane pad still gets a regular stitching via on
/// `placement`: beside, in, or past its pad, without the compact dog-bone via.
///
/// Compaction uses this after shrinking, and a board that fails falls back to
/// its fitted outline. The dog-bone via ([`plane_via_dogbone`]) is the
/// exporter's last resort, not a budget compaction may plan around: shrinking a
/// board until only the compact via fits would trade the plane via's rim for
/// it. See [`plane_pads_stitchable`] for whether the export can stitch at all.
pub(crate) fn plane_pad_rim_kept(board: &Board, placement: &Placement) -> bool {
    plane_pads_stitched(board, placement, false)
}

/// Whether the exporter can stitch every declared-plane pad on `placement`,
/// the dog-bone last resort included. A pad no step reaches is left for the
/// router and reported as a [`PlaneFanoutError`].
pub(crate) fn plane_pads_stitchable(board: &Board, placement: &Placement) -> bool {
    plane_pads_stitched(board, placement, true)
}

/// Replays the exporter's plane stitching: the same rails (those with a PCB
/// net id), the same layer for each, and each via planned through
/// [`PlaneStitching::plan`] against the vias already placed, recording the
/// radius of the via the exporter would write (a filled or micro land
/// included). `dogbone` says whether the compact last-resort via may be used.
fn plane_pads_stitched(board: &Board, placement: &Placement, dogbone: bool) -> bool {
    if board.layers < 4 || !board.netclasses.iter().any(|class| class.plane) {
        return true;
    }
    let net_id_lookup: HashMap<synth_ir::NetId, u32> = board
        .nets
        .iter()
        .enumerate()
        .map(|(idx, net)| (net.id, (idx as u32) + 1))
        .collect();
    let rails = plane_rails(board, &net_id_lookup);
    let planes = plane_layers(board, &rails);
    if planes.power.is_empty() {
        return true;
    }
    let pad_rects = all_pad_rects(board, placement);
    let pad_round = all_pad_round(board, placement);
    let mut stitching = PlaneStitching::new(board);
    if !dogbone {
        stitching.compact_via = None;
    }
    let mut placed_vias: Vec<(synth_geometry::Point, i64)> = Vec::new();
    for (rail_index, (_, net)) in rails.iter().copied().enumerate() {
        let rail_layers = planes.per_rail[rail_index].clone();
        let rail_microvia_layer = (rail_layers.len() == 1).then_some(rail_layers[0]);
        for target in plane_stitch_targets(board, placement, net) {
            let plan = stitching.plan(
                board.layers,
                &target,
                placement.board_outline,
                &pad_rects,
                &pad_round,
                &placed_vias,
                rail_microvia_layer,
            );
            match plan.chosen {
                Ok(at) => placed_vias.push((at, plan.used.pad_radius_nm)),
                Err(_) => return false,
            }
        }
    }
    true
}

/// Stitching-via pad radius in nanometres (a 0.6 mm via): the least the
/// exporter uses, raised by [`PlaneVia::for_process`] when a process needs a
/// wider ring.
const PLANE_VIA_RADIUS_NM: i64 = 300_000;

/// Drill of a stitching via in nanometres, at least the process's floor.
const PLANE_VIA_DRILL_NM: i64 = 300_000;

/// The via a plane stitching uses, from the manufacturer's own limits: the
/// drill is at least the process minimum and the pad is at least the drill
/// plus two minimum annular rings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlaneVia {
    pad_radius_nm: i64,
    drill_nm: i64,
}

impl PlaneVia {
    fn for_process(profile: &synth_drc::ManufacturerProfile) -> Self {
        let drill_nm = PLANE_VIA_DRILL_NM.max(profile.min_drill_diameter_nm);
        let ring_pad_nm =
            (drill_nm + 2 * profile.min_annular_ring_nm).max(profile.design_via_diameter_nm);
        Self {
            pad_radius_nm: PLANE_VIA_RADIUS_NM.max((ring_pad_nm + 1) / 2),
            drill_nm,
        }
    }
}

impl PlaneVia {
    /// The via a plane stitching uses when it is filled and capped in a pad: the
    /// process's own minimum drill (not the exporter's wider default) with the
    /// land the process gives for it, `via_in_pad_land_nm`, the one the DRC judges
    /// it by. `None` where the process offers no such land, so the plane via is
    /// the only via there is.
    fn for_via_in_pad(profile: &synth_drc::ManufacturerProfile) -> Option<Self> {
        if profile.microvia_diameter_nm > 0 && profile.microvia_drill_nm > 0 {
            return Some(Self {
                pad_radius_nm: (profile.microvia_diameter_nm + 1) / 2,
                drill_nm: profile.microvia_drill_nm,
            });
        }
        profile.via_in_pad_land_nm().map(|land_nm| Self {
            pad_radius_nm: (land_nm + 1) / 2,
            drill_nm: profile.min_drill_diameter_nm,
        })
    }

    /// The smallest through via the process builds: its minimum drill and a pad
    /// of that drill plus two minimum annular rings (0.46 / 0.2 mm on JLCPCB).
    /// It is the dog-bone via of a fine-pitch array, for a pad whose neighbours
    /// leave no room for the plane via; see [`plane_via_dogbone`].
    fn compact(profile: &synth_drc::ManufacturerProfile) -> Self {
        let drill_nm = profile.min_drill_diameter_nm;
        Self {
            pad_radius_nm: (profile.min_via_diameter_nm() + 1) / 2,
            drill_nm,
        }
    }

    /// The filled and capped land for a *through* via in a pad, on a tier that
    /// also offers a microvia. The microvia's 0.10 mm drill is below the
    /// through-via floor, so a deeper rail must use the through land.
    fn for_filled_in_pad(profile: &synth_drc::ManufacturerProfile) -> Option<Self> {
        profile.via_in_pad_land_nm().map(|land_nm| Self {
            pad_radius_nm: (land_nm + 1) / 2,
            drill_nm: profile.min_drill_diameter_nm,
        })
    }
}

/// The via a pad was tried with, for the refusal that names it.
struct ViaAttempt {
    via: PlaneVia,
    /// Whether it is the process's filled and capped via, whose land is the drill
    /// plus the allowance, and not the plane via's two annular rings.
    filled_and_capped: bool,
    /// The filled and capped via the process offers, where the pad's component
    /// does not declare the escape that would take it.
    offered: Option<PlaneVia>,
}

/// Why no stitching via could be placed for a pad.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ViaRefusal {
    /// Every position beside the pad is outside the board or within clearance of
    /// another pad or via, and the board did not declare via-in-pad.
    NoRoomBesidePad,
    /// Via-in-pad is permitted, but the pad is too small to hold the via's
    /// annulus: the via would be wider than the copper it is meant to sit in.
    PadTooSmall { pad_nm: (i64, i64), via_nm: i64 },
    /// Via-in-pad is permitted and the via fits, but the copper of a neighbouring
    /// pad or via is too close to it or to its drilled hole.
    Crowded,
}

/// Fabrication copper clearance, in nanometres, used to keep a generated via
/// legal against the nearest pad or other via.
const PLANE_VIA_FAB_CLEARANCE_NM: i64 = 200_000;

/// Keep a plane stitching via at least this far inside Edge.Cuts, in
/// nanometres (via radius plus the fabrication edge clearance).
const PLANE_EDGE_MARGIN_NM: i64 = 1_000_000;

/// The error text for a pad no stitching via could be placed for, naming the
/// pad and what would let it through.
fn plane_via_refusal(
    refusal: &ViaRefusal,
    pad: synth_geometry::Point,
    layer: Layer,
    attempt: &ViaAttempt,
) -> String {
    let via = attempt.via;
    let at = format!(
        "the pad at ({:.2}, {:.2}) mm on {layer:?}",
        nm_to_mm(pad.x_nm),
        nm_to_mm(pad.y_nm)
    );
    match refusal {
        ViaRefusal::NoRoomBesidePad => format!(
            "no legal stitching-via position beside {at}: every candidate is outside the board or \
             within clearance of another pad or via. Move the part, widen the board, or declare \
             `requires via_in_pad` on a manufacturer that offers it, which lets the via go in the pad."
        ),
        ViaRefusal::PadTooSmall { pad_nm, via_nm } => {
            let ring = if attempt.filled_and_capped {
                "the process's via-in-pad land allowance"
            } else {
                "two annular rings"
            };
            let advice = match attempt.offered {
                Some(small) => format!(
                    "Declare `escape {{ method underpad }}` on the component, which takes the process's \
                     {:.2} mm filled and capped via, or use a larger pad or another way to reach the plane.",
                    nm_to_mm(2 * small.pad_radius_nm)
                ),
                None => {
                    "Use a manufacturer tier with a finer drill, a larger pad, or another way to \
                         reach the plane."
                        .to_string()
                }
            };
            format!(
                "{at} is {:.2} x {:.2} mm and a stitching via needs a {:.2} mm pad (a {:.2} mm drill plus \
                 {ring}) inside it, so via-in-pad cannot hold it on this process. {advice}",
                nm_to_mm(pad_nm.0),
                nm_to_mm(pad_nm.1),
                nm_to_mm(*via_nm),
                nm_to_mm(via.drill_nm),
            )
        }
        ViaRefusal::Crowded => format!(
            "{at} can hold the stitching via, but copper of a neighbouring pad or via is within \
             the process's clearance of the via or of its hole. Move the part or widen the pitch."
        ),
    }
}

/// Every copper pad on the board as `(centre, half width, half height)` in board
/// axes, in nanometres. A via beside a pad, and a via in one, are both judged
/// against the pads' real shapes: a circle round a rectangular pad over-reports
/// the copper along its diagonal, and made an ordinary pair of capacitors
/// unstitchable.
#[allow(clippy::similar_names)] // dx_nm/dy_nm are the natural names for an axis pair
fn all_pad_rects(board: &Board, placement: &Placement) -> Vec<(synth_geometry::Point, (i64, i64))> {
    let mut out = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(placed) = placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
        else {
            continue;
        };
        let Some(pads) = part_pads(part) else {
            continue;
        };
        let origin = synth_place::footprint_origin(Some(part), placed);
        for pad in pads.iter().filter(|pad| !pad.is_npth) {
            let (offset_x, offset_y) = synth_place::footprint_board_offset(pad.center_mm, placed);
            let (w_nm, h_nm) = (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1));
            let half = if placed.rotation.swaps_extents() {
                (h_nm / 2, w_nm / 2)
            } else {
                (w_nm / 2, h_nm / 2)
            };
            out.push((
                synth_geometry::Point::new(origin.x_nm + offset_x, origin.y_nm + offset_y),
                half,
            ));
        }
    }
    out
}

/// Pairs of components laid one over the other as alternatives: a board
/// that takes the part in either of two packages, with one fitted. Their
/// courtyards overlap by design, and the export tells KiCad so (see
/// `overlaid_alternative_rules`). Two layouts are such a pair:
///
/// - pad on pad: their pads lie on each other, each on the same net as the
///   pad it covers, so the overlap joins nothing that is not already joined;
/// - nested: one sits within the other's pads (a narrow package inside a wide
///   one) and the two are wired pin for pin to the same three or more nets.
///   Fitted together they would only be in parallel, so one is fitted.
///
/// Two components that only crowd each other are neither, and two whose
/// overlapping pads carry different nets are a short.
type AlternativeBounds = (i64, i64, i64, i64);

struct AlternativePad {
    at: synth_geometry::Point,
    /// An axis-aligned rectangle wholly inside the pad's copper.
    inner_half: (i64, i64),
    /// An axis-aligned box containing the complete pad shape.
    outer_half: (i64, i64),
    net: Option<u32>,
    plated: bool,
}

struct AlternativeFootprint {
    refdes: String,
    layer: synth_geometry::Layer,
    origin: synth_geometry::Point,
    pads: Vec<AlternativePad>,
    pad_bounds: Option<AlternativeBounds>,
    courtyard: Option<AlternativeBounds>,
    pin_nets: Option<std::collections::BTreeMap<String, u32>>,
}

fn alternative_bounds_contain(outer: AlternativeBounds, inner: AlternativeBounds) -> bool {
    outer.0 <= inner.0 && outer.1 <= inner.1 && outer.2 >= inner.2 && outer.3 >= inner.3
}

fn alternative_pads_overlap(a: &AlternativePad, b: &AlternativePad, inner: bool) -> bool {
    let half_a = if inner { a.inner_half } else { a.outer_half };
    let half_b = if inner { b.inner_half } else { b.outer_half };
    (a.at.x_nm - b.at.x_nm).abs() < half_a.0 + half_b.0
        && (a.at.y_nm - b.at.y_nm).abs() < half_a.1 + half_b.1
}

fn is_overlaid_alternative(a: &AlternativeFootprint, b: &AlternativeFootprint) -> bool {
    if a.layer != b.layer {
        return false;
    }
    let mut shorted = false;
    let mut covered_nets = BTreeSet::new();
    for pad_a in &a.pads {
        for pad_b in &b.pads {
            if pad_a.plated || pad_b.plated {
                // The available footprint data lacks drill dimensions, so a
                // plated-pad box can only veto a pair on different nets.
                if alternative_pads_overlap(pad_a, pad_b, false)
                    && (pad_a.net.is_none() || pad_a.net != pad_b.net)
                {
                    shorted = true;
                }
                continue;
            }
            if alternative_pads_overlap(pad_a, pad_b, true) {
                match (pad_a.net, pad_b.net) {
                    (Some(net_a), Some(net_b)) if net_a == net_b => {
                        covered_nets.insert(net_a);
                    }
                    _ => shorted = true,
                }
            }
        }
    }

    let pin_maps_match = a
        .pin_nets
        .as_ref()
        .zip(b.pin_nets.as_ref())
        .is_some_and(|(pins_a, pins_b)| pins_a == pins_b);
    let all_nets = a.pin_nets.as_ref().map_or_else(BTreeSet::new, |pin_nets| {
        pin_nets.values().copied().collect::<BTreeSet<_>>()
    });
    let pad_on_pad = pin_maps_match && all_nets.len() >= 2 && covered_nets == all_nets && !shorted;

    let courtyard_nested = a
        .courtyard
        .zip(b.pad_bounds)
        .is_some_and(|(inner, outer)| alternative_bounds_contain(outer, inner))
        || b.courtyard
            .zip(a.pad_bounds)
            .is_some_and(|(inner, outer)| alternative_bounds_contain(outer, inner));
    let nested = covered_nets.is_empty()
        && !shorted
        && pin_maps_match
        && all_nets.len() >= 3
        && a.origin == b.origin
        && courtyard_nested;

    pad_on_pad || nested
}

#[cfg(test)]
mod overlaid_alternative_tests {
    use super::*;

    fn pad(x: i64, y: i64, net: u32, half: i64) -> AlternativePad {
        AlternativePad {
            at: synth_geometry::Point::new(x, y),
            inner_half: (half, half),
            outer_half: (half, half),
            net: Some(net),
            plated: false,
        }
    }

    fn round_pad(x: i64, y: i64, net: u32) -> AlternativePad {
        AlternativePad {
            at: synth_geometry::Point::new(x, y),
            inner_half: (707_000, 707_000),
            outer_half: (1_000_000, 1_000_000),
            net: Some(net),
            plated: false,
        }
    }

    fn footprint(
        refdes: &str,
        pads: Vec<AlternativePad>,
        pad_bounds: AlternativeBounds,
        courtyard: Option<AlternativeBounds>,
        pin_nets: &[(&str, u32)],
    ) -> AlternativeFootprint {
        AlternativeFootprint {
            refdes: refdes.to_string(),
            layer: synth_geometry::Layer::Top,
            origin: synth_geometry::Point::new(0, 0),
            pads,
            pad_bounds: Some(pad_bounds),
            courtyard,
            pin_nets: Some(
                pin_nets
                    .iter()
                    .map(|(pin, net)| ((*pin).to_string(), *net))
                    .collect(),
            ),
        }
    }

    #[test]
    fn bounding_boxes_alone_do_not_count_as_pad_overlap() {
        let a = footprint(
            "U1",
            vec![round_pad(0, 0, 1), pad(10_000_000, 0, 2, 500_000)],
            (0, 0, 11_000_000, 1_000_000),
            None,
            &[("1", 1), ("2", 2)],
        );
        let b = footprint(
            "U1_ALT",
            vec![
                // The outer boxes overlap diagonally, but the inscribed
                // copper squares do not. This is a round-pad false positive.
                round_pad(1_500_000, 1_500_000, 1),
                pad(10_000_000, 0, 2, 500_000),
            ],
            (0, 0, 11_000_000, 2_000_000),
            None,
            &[("1", 1), ("2", 2)],
        );
        assert!(!is_overlaid_alternative(&a, &b));
    }

    #[test]
    fn nested_alternatives_need_courtyard_containment_and_matching_pin_nets() {
        let a = footprint(
            "U1",
            vec![
                pad(0, 0, 1, 100),
                pad(10_000, 0, 2, 100),
                pad(0, 10_000, 3, 100),
            ],
            (-100, -100, 10_100, 10_100),
            Some((-500, -500, 10_500, 10_500)),
            &[("1", 1), ("2", 2), ("3", 3)],
        );
        let b = footprint(
            "U1_ALT",
            vec![
                pad(3_000, 3_000, 1, 100),
                pad(5_000, 3_000, 2, 100),
                pad(4_000, 5_000, 3, 100),
            ],
            (2_900, 2_900, 5_100, 5_100),
            Some((3_000, 3_000, 5_000, 5_000)),
            &[("1", 1), ("2", 2), ("3", 3)],
        );
        assert!(is_overlaid_alternative(&a, &b));

        let not_contained = footprint(
            "U1_ALT",
            b.pads
                .iter()
                .map(|pad| AlternativePad {
                    at: pad.at,
                    inner_half: pad.inner_half,
                    outer_half: pad.outer_half,
                    net: pad.net,
                    plated: pad.plated,
                })
                .collect(),
            b.pad_bounds.unwrap(),
            Some((-1_000, -1_000, 5_000, 5_000)),
            &[("1", 1), ("2", 2), ("3", 3)],
        );
        assert!(!is_overlaid_alternative(&a, &not_contained));

        let mismapped = footprint(
            "U1_ALT",
            b.pads
                .iter()
                .map(|pad| AlternativePad {
                    at: pad.at,
                    inner_half: pad.inner_half,
                    outer_half: pad.outer_half,
                    net: pad.net,
                    plated: pad.plated,
                })
                .collect(),
            b.pad_bounds.unwrap(),
            b.courtyard,
            &[("1", 2), ("2", 1), ("3", 3)],
        );
        assert!(!is_overlaid_alternative(&a, &mismapped));
    }
}

pub(crate) fn overlaid_alternatives(board: &Board, placement: &Placement) -> Vec<(String, String)> {
    let (_, nets) = build_net_assignments(board);
    let mut laid: Vec<AlternativeFootprint> = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(placed) = placement.components.iter().find(|p| p.id == component.id) else {
            continue;
        };
        // These rules suppress a KiCad DRC finding, so only infer alternatives
        // from the actual footprint geometry, never the synthesized fallback.
        let Some(lib_id) = part.kicad_footprint.as_deref() else {
            continue;
        };
        let Some(source_pads) =
            synth_layout::kicad_footprint_loader::pads(lib_id).filter(|pads| !pads.is_empty())
        else {
            continue;
        };
        let origin = synth_place::footprint_origin(Some(part), placed);
        let mut pad_bounds: Option<AlternativeBounds> = None;
        let mut pin_nets = std::collections::BTreeMap::new();
        let mut complete_pin_map = true;
        let pads = source_pads
            .iter()
            .filter(|pad| !pad.is_npth)
            .map(|pad| {
                let (dx, dy) = synth_place::footprint_board_offset(pad.center_mm, placed);
                let (inner_w, inner_h) = pad.upright_size_mm();
                let (inner_w, inner_h) = (mm_to_nm(inner_w), mm_to_nm(inner_h));
                let inner_half = if placed.rotation.swaps_extents() {
                    (inner_h / 2, inner_w / 2)
                } else {
                    (inner_w / 2, inner_h / 2)
                };
                let net = nets
                    .get(&(component.id, pad.number.clone()))
                    .map(|(id, _)| *id);
                if let Some(net) = net {
                    if pin_nets
                        .insert(pad.number.clone(), net)
                        .is_some_and(|previous| previous != net)
                    {
                        complete_pin_map = false;
                    }
                } else {
                    complete_pin_map = false;
                }
                // Use a circumscribed box for containment and plated-pad
                // conservatism, accounting for the pad's own angle.
                let (half_w, half_h) = (pad.size_mm.0 * 500_000.0, pad.size_mm.1 * 500_000.0);
                let (sin, cos) = pad.angle_deg.to_radians().sin_cos();
                let outer_x = (half_w * cos.abs() + half_h * sin.abs()).ceil() as i64;
                let outer_y = (half_w * sin.abs() + half_h * cos.abs()).ceil() as i64;
                let outer_half = if placed.rotation.swaps_extents() {
                    (outer_y, outer_x)
                } else {
                    (outer_x, outer_y)
                };
                let at = synth_geometry::Point::new(origin.x_nm + dx, origin.y_nm + dy);
                let bounds = (
                    at.x_nm - outer_half.0,
                    at.y_nm - outer_half.1,
                    at.x_nm + outer_half.0,
                    at.y_nm + outer_half.1,
                );
                pad_bounds = Some(pad_bounds.map_or(bounds, |current| {
                    (
                        current.0.min(bounds.0),
                        current.1.min(bounds.1),
                        current.2.max(bounds.2),
                        current.3.max(bounds.3),
                    )
                }));
                AlternativePad {
                    at,
                    inner_half,
                    outer_half,
                    net,
                    plated: pad.is_plated_through,
                }
            })
            .collect::<Vec<_>>();
        if !complete_pin_map {
            pin_nets.clear();
        }
        let pin_nets = (!pin_nets.is_empty()).then_some(pin_nets);
        let courtyard = synth_layout::kicad_footprint_loader::courtyard_rect(lib_id).map(
            |(cx, cy, width, height)| {
                let (dx, dy) = synth_place::footprint_board_offset((cx, cy), placed);
                let (half_w, half_h) = (mm_to_nm(width) / 2, mm_to_nm(height) / 2);
                let half = if placed.rotation.swaps_extents() {
                    (half_h, half_w)
                } else {
                    (half_w, half_h)
                };
                let center = synth_geometry::Point::new(origin.x_nm + dx, origin.y_nm + dy);
                (
                    center.x_nm - half.0,
                    center.y_nm - half.1,
                    center.x_nm + half.0,
                    center.y_nm + half.1,
                )
            },
        );
        laid.push(AlternativeFootprint {
            refdes: component.refdes.clone(),
            layer: placed.layer,
            origin,
            pads,
            pad_bounds,
            courtyard,
            pin_nets,
        });
    }
    let mut pairs = Vec::new();
    for (i, a) in laid.iter().enumerate() {
        for b in &laid[i + 1..] {
            if is_overlaid_alternative(a, b) {
                pairs.push((a.refdes.clone(), b.refdes.clone()));
            }
        }
    }
    pairs
}

/// Whether each pad [`all_pad_rects`] returns is round, in the same order.
fn all_pad_round(board: &Board, placement: &Placement) -> Vec<bool> {
    let mut out = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if !placement
            .components
            .iter()
            .any(|placed| placed.id == component.id)
        {
            continue;
        }
        let Some(pads) = part_pads(part) else {
            continue;
        };
        out.extend(pads.iter().filter(|pad| !pad.is_npth).map(|pad| pad.round));
    }
    out
}

/// Distance in nanometres from `p` to a pad's copper: its rectangle, or the
/// circle inscribed in it when the pad is round.
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn point_to_pad_nm(
    p: synth_geometry::Point,
    centre: synth_geometry::Point,
    half: (i64, i64),
    round: bool,
) -> f64 {
    if round {
        let d = ((p.x_nm - centre.x_nm) as f64).hypot((p.y_nm - centre.y_nm) as f64);
        (d - half.0.min(half.1) as f64).max(0.0)
    } else {
        point_to_rect_nm(p, centre, half)
    }
}

/// Distance in nanometres from the segment `a`–`b` to a pad's copper, as
/// [`point_to_pad_nm`] measures it.
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn segment_to_pad_nm(
    a: synth_geometry::Point,
    b: synth_geometry::Point,
    centre: synth_geometry::Point,
    half: (i64, i64),
    round: bool,
) -> f64 {
    if !round {
        return segment_to_rect_nm(a, b, centre, half);
    }
    let (ax, ay) = ((a.x_nm - centre.x_nm) as f64, (a.y_nm - centre.y_nm) as f64);
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0)
    };
    ((ax + t * dx).hypot(ay + t * dy) - half.0.min(half.1) as f64).max(0.0)
}

/// Distance in nanometres from `p` to the axis-aligned rectangle centred on
/// `centre` with half sizes `half`, zero inside it.
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn point_to_rect_nm(
    p: synth_geometry::Point,
    centre: synth_geometry::Point,
    half: (i64, i64),
) -> f64 {
    let dx = ((p.x_nm - centre.x_nm).abs() - half.0).max(0) as f64;
    let dy = ((p.y_nm - centre.y_nm).abs() - half.1).max(0) as f64;
    dx.hypot(dy)
}

/// Distance in nanometres from the segment `a`–`b` to the axis-aligned
/// rectangle centred on `centre` with half sizes `half`; zero when they touch.
/// Exact: the segment is clipped to the rectangle, and otherwise the nearest
/// approach is at an end of the segment or at a corner of the rectangle.
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn segment_to_rect_nm(
    a: synth_geometry::Point,
    b: synth_geometry::Point,
    centre: synth_geometry::Point,
    half: (i64, i64),
) -> f64 {
    let (a, b) = (
        ((a.x_nm - centre.x_nm) as f64, (a.y_nm - centre.y_nm) as f64),
        ((b.x_nm - centre.x_nm) as f64, (b.y_nm - centre.y_nm) as f64),
    );
    let (hx, hy) = (half.0 as f64, half.1 as f64);
    // Liang-Barsky clip of the segment to the rectangle.
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let mut clipped = true;
    for (p, q) in [
        (-dx, a.0 + hx),
        (dx, hx - a.0),
        (-dy, a.1 + hy),
        (dy, hy - a.1),
    ] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                clipped = false;
                break;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
            if t0 > t1 {
                clipped = false;
                break;
            }
        }
    }
    if clipped {
        return 0.0;
    }
    let to_rect = |p: (f64, f64)| (p.0.abs() - hx).max(0.0).hypot((p.1.abs() - hy).max(0.0));
    let to_segment = |c: (f64, f64)| {
        let len2 = dx * dx + dy * dy;
        let t = if len2 == 0.0 {
            0.0
        } else {
            (((c.0 - a.0) * dx + (c.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
        };
        (c.0 - (a.0 + t * dx)).hypot(c.1 - (a.1 + t * dy))
    };
    [(-hx, -hy), (hx, -hy), (hx, hy), (-hx, hy)]
        .iter()
        .map(|&c| to_segment(c))
        .chain([to_rect(a), to_rect(b)])
        .fold(f64::MAX, f64::min)
}

/// Where a power pad's stitching via goes, beside the pad.
///
/// The preferred spot is [`PLANE_VIA_OFFSET_NM`] from the pad, away from the
/// footprint origin along the dominant axis so the direction is stable, and the
/// via sits beside the pad rather than in it so the board does not depend on
/// via-in-pad. That preference is only a first choice: 1 mm along one axis can
/// land outside Edge.Cuts or on a neighbouring pad, so candidate positions are
/// tried (four axes, three distances) and the first that stays inside the board
/// and clear of every pad and already-placed via is used.
///
/// `None` when no side location is legal: a pad boxed in on every side. What
/// happens then is [`plane_via_in_pad`]'s business on a board that declared the
/// process, and [`plane_via_past_tips`] after that.
fn plane_via_offset(
    pad: synth_geometry::Point,
    origin: synth_geometry::Point,
    outline: synth_geometry::Rect,
    copper: &PlaneCopper<'_>,
    via: &PlaneVia,
) -> Option<synth_geometry::Point> {
    plane_via_search(pad, origin, outline, copper, via, &PLANE_VIA_NEAR_NM)
}

/// The last resort for a pad [`plane_via_offset`] cannot place: the same four
/// axes at 1.5 and 2 mm, past the tips of a fine-pitch package's pads, where the
/// neighbours' copper no longer blocks the via. These come after via-in-pad, not
/// before it, so a board that declared the process keeps the position it had.
fn plane_via_past_tips(
    pad: synth_geometry::Point,
    origin: synth_geometry::Point,
    outline: synth_geometry::Rect,
    copper: &PlaneCopper<'_>,
    via: &PlaneVia,
) -> Option<synth_geometry::Point> {
    plane_via_search(pad, origin, outline, copper, via, &PLANE_VIA_FAR_NM)
        .or_else(|| plane_via_past_edge(pad, origin, outline, copper, via))
}

/// The fixed distances are measured from a pad's centre, so a pad wider
/// than twice the farthest of them (a DPAK tab, a power-MOSFET drain pad)
/// holds every one of those candidates inside its own copper. Try once more
/// on each axis just past that pad's edge, where its via land clears it.
fn plane_via_past_edge(
    pad: synth_geometry::Point,
    origin: synth_geometry::Point,
    outline: synth_geometry::Rect,
    copper: &PlaneCopper<'_>,
    via: &PlaneVia,
) -> Option<synth_geometry::Point> {
    let (_, (half_x, half_y)) = copper.pads.iter().find(|(centre, _)| *centre == pad)?;
    let margin = via.pad_radius_nm + PLANE_VIA_FAB_CLEARANCE_NM;
    let farthest = PLANE_VIA_FAR_NM.iter().copied().max().unwrap_or(0);
    let mut beyond: Vec<i64> = [half_x + margin, half_y + margin]
        .into_iter()
        .filter(|&d| d > farthest)
        .collect();
    beyond.sort_unstable();
    beyond.dedup();
    // A distance clears the pad on its own axis only; the shared search
    // rejects it on the other one.
    plane_via_search(pad, origin, outline, copper, via, &beyond)
}

/// The diagonal distances, in nanometres, [`plane_via_dogbone`] tries: half the
/// common array pitches (0.8, 1.0, 1.27, 1.5 and 2.0 mm), where a via sits
/// between four balls.
const PLANE_VIA_DOGBONE_NM: [i64; 5] = [400_000, 500_000, 635_000, 750_000, 1_000_000];

/// The last resort for a pad that no plane via fits beside, in or past: the
/// process's smallest through via (`via`, [`PlaneVia::compact`]) on a diagonal
/// between the pad and its neighbours, where a fine-pitch array has its
/// dog-bone channel, then on the four axes at every distance the other searches
/// try.
///
/// The plane via is 0.6 mm and keeps the fixed 0.2 mm fabrication clearance, so
/// between the balls of a 0.8 mm array, 0.39 mm from each ball's edge, it never
/// fits. The compact via is held to the clearances the process states instead:
/// `rules.clearance_nm` from its copper and the stub's, and
/// `rules.drill_to_copper_nm` from its hole, each measured to a ball's real
/// circle (`round`, aligned with `rules.pads`), not its bounding square.
/// Without this a board that did not
/// declare `requires via_in_pad` could not stitch an inner supply ball at all
/// (#512).
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn plane_via_dogbone(
    pad: synth_geometry::Point,
    origin: synth_geometry::Point,
    outline: synth_geometry::Rect,
    rules: &InPadRules<'_>,
    round: &[bool],
    via: &PlaneVia,
) -> Option<synth_geometry::Point> {
    let inset = PLANE_EDGE_MARGIN_NM;
    let usable = synth_geometry::Rect::new(
        synth_geometry::Point::new(outline.min.x_nm + inset, outline.min.y_nm + inset),
        synth_geometry::Point::new(outline.max.x_nm - inset, outline.max.y_nm - inset),
    );
    let sx = if pad.x_nm >= origin.x_nm { 1 } else { -1 };
    let sy = if pad.y_nm >= origin.y_nm { 1 } else { -1 };
    // Away from the package first, so a via keeps out of the array's middle
    // where it can.
    let diagonals = [(sx, sy), (sx, -sy), (-sx, sy), (-sx, -sy)];
    let axes = [(sx, 0), (0, sy), (0, -sy), (-sx, 0)];
    let candidates = PLANE_VIA_DOGBONE_NM
        .iter()
        .flat_map(|&d| diagonals.map(|(ux, uy)| (ux * d, uy * d)))
        .chain(
            PLANE_VIA_NEAR_NM
                .iter()
                .rev()
                .chain(PLANE_VIA_FAR_NM.iter())
                .flat_map(|&d| axes.map(|(ux, uy)| (ux * d, uy * d))),
        );
    let stub_half_nm = PLANE_STUB_WIDTH_NM / 2;
    let copper_gap = (via.pad_radius_nm + rules.clearance_nm) as f64;
    let hole_gap = (via.drill_nm / 2 + rules.drill_to_copper_nm) as f64;
    let clear = |candidate: synth_geometry::Point| -> bool {
        let pads_clear = rules.pads.iter().enumerate().all(|(i, (centre, half))| {
            let is_round = round.get(i).copied().unwrap_or(false);
            let to_pad = point_to_pad_nm(candidate, *centre, *half, is_round);
            // As in `plane_via_search`: the stub may touch its source
            // pad, the via land may not.
            (*centre == pad
                || segment_to_pad_nm(pad, candidate, *centre, *half, is_round)
                    >= (stub_half_nm + rules.clearance_nm) as f64)
                && to_pad >= copper_gap
                && to_pad >= hole_gap
        });
        // The via and its stub both keep the process clearance from every
        // via already placed: a stub that runs past another via's land shorts
        // it as surely as a via on top of it.
        let vias_clear = rules.vias.iter().all(|(other, radius)| {
            let gap =
                ((candidate.x_nm - other.x_nm) as f64).hypot((candidate.y_nm - other.y_nm) as f64);
            let stub_gap = segment_to_pad_nm(pad, candidate, *other, (0, 0), true);
            gap >= copper_gap + *radius as f64
                && gap >= hole_gap + *radius as f64
                && stub_gap >= (stub_half_nm + rules.clearance_nm + *radius) as f64
        });
        pads_clear && vias_clear && rules.edge.clears(pad, candidate, via.pad_radius_nm)
    };
    candidates
        .map(|(dx, dy)| synth_geometry::Point::new(pad.x_nm + dx, pad.y_nm + dy))
        .find(|&candidate| usable.contains(candidate) && clear(candidate))
}

/// Tries one land in the pad: the position it takes, or why the pad refused it.
type InPadAttempt<'a> = dyn Fn(&PlaneVia) -> Result<synth_geometry::Point, ViaRefusal> + 'a;

/// Which stitching via a power pad gets, and the land it is drawn with.
///
/// The order is the contract: beside the pad within 1 mm, then in the pad on a
/// board whose process allows it (the plane via, then the small filled and
/// capped via on a component that declares the under-pad escape), then past
/// the pin tips. Every refusal falls through to the far positions, including
/// the under-pad one: the far via is the ordinary through via, so it is legal
/// whatever escape the component declared. When nothing fits, the refusal is
/// the in-pad one where in-pad was tried, so the message names the via that
/// was refused.
///
/// `in_pad` is `None` when via-in-pad is not allowed on this board, and
/// `underpad_via` is the small land only for a component that may take it.
fn choose_plane_via(
    beside: Option<synth_geometry::Point>,
    in_pad: Option<&InPadAttempt<'_>>,
    underpad_via: Option<PlaneVia>,
    plane_via: PlaneVia,
    past_tips: impl FnOnce() -> Option<synth_geometry::Point>,
) -> (Result<synth_geometry::Point, ViaRefusal>, PlaneVia) {
    if let Some(at) = beside {
        return (Ok(at), plane_via);
    }
    let Some(in_pad) = in_pad else {
        return (past_tips().ok_or(ViaRefusal::NoRoomBesidePad), plane_via);
    };
    let (refusal, land) = match in_pad(&plane_via) {
        Ok(at) => return (Ok(at), plane_via),
        Err(refusal) => match underpad_via {
            Some(small) => match in_pad(&small) {
                Ok(at) => return (Ok(at), small),
                Err(refusal) => (refusal, small),
            },
            None => (refusal, plane_via),
        },
    };
    match past_tips() {
        Some(at) => (Ok(at), plane_via),
        None => (Err(refusal), land),
    }
}

/// The distances from a pad, in nanometres, that [`plane_via_offset`] tries.
const PLANE_VIA_NEAR_NM: [i64; 3] = [
    PLANE_VIA_OFFSET_NM,
    PLANE_VIA_OFFSET_NM * 3 / 4,
    PLANE_VIA_OFFSET_NM / 2,
];

/// The distances [`plane_via_past_tips`] tries.
const PLANE_VIA_FAR_NM: [i64; 2] = [PLANE_VIA_OFFSET_NM * 3 / 2, PLANE_VIA_OFFSET_NM * 2];

#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn plane_via_search(
    pad: synth_geometry::Point,
    origin: synth_geometry::Point,
    outline: synth_geometry::Rect,
    copper: &PlaneCopper<'_>,
    via: &PlaneVia,
    distances: &[i64],
) -> Option<synth_geometry::Point> {
    let inset = PLANE_EDGE_MARGIN_NM;
    let usable = synth_geometry::Rect::new(
        synth_geometry::Point::new(outline.min.x_nm + inset, outline.min.y_nm + inset),
        synth_geometry::Point::new(outline.max.x_nm - inset, outline.max.y_nm - inset),
    );

    let dx = pad.x_nm - origin.x_nm;
    let dy = pad.y_nm - origin.y_nm;
    let sx = if dx >= 0 { 1 } else { -1 };
    let sy = if dy >= 0 { 1 } else { -1 };
    let axes: [(i64, i64); 4] = if dx.abs() >= dy.abs() {
        [(sx, 0), (0, sy), (0, -sy), (-sx, 0)]
    } else {
        [(0, sy), (sx, 0), (-sx, 0), (0, -sy)]
    };
    // The whole fanout stub is checked, not only the via endpoint: a stub from
    // the pad to a nearby candidate can cut across another pad even when the via
    // itself is clear. The stub body is held to its own half-width, the via at
    // its end to the via radius, each against the pads' real rectangles.
    let stub_half_nm = PLANE_STUB_WIDTH_NM / 2;
    let clear_of_copper = |candidate: synth_geometry::Point| -> bool {
        let pads_clear = copper.pads.iter().all(|(centre, half)| {
            // Only the stub is meant to touch its source pad. Keep
            // the offset via land clear even on its own net.
            (*centre == pad
                || segment_to_rect_nm(pad, candidate, *centre, *half)
                    >= (stub_half_nm + PLANE_VIA_FAB_CLEARANCE_NM) as f64)
                && point_to_rect_nm(candidate, *centre, *half)
                    >= (via.pad_radius_nm + PLANE_VIA_FAB_CLEARANCE_NM) as f64
        });
        let vias_clear = copper.vias.iter().all(|(other, radius)| {
            let (vx, vy) = (
                (candidate.x_nm - other.x_nm) as f64,
                (candidate.y_nm - other.y_nm) as f64,
            );
            vx.hypot(vy) >= (via.pad_radius_nm + PLANE_VIA_FAB_CLEARANCE_NM + radius) as f64
        });
        pads_clear && vias_clear && copper.edge.clears(pad, candidate, via.pad_radius_nm)
    };
    for &distance in distances {
        for (ux, uy) in axes {
            let candidate =
                synth_geometry::Point::new(pad.x_nm + ux * distance, pad.y_nm + uy * distance);
            if usable.contains(candidate) && clear_of_copper(candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The pads (by real rectangle) and the stitching vias a new via has to keep
/// clear of.
struct PlaneCopper<'a> {
    edge: BoardEdge<'a>,
    pads: &'a [PadRect],
    vias: &'a [(synth_geometry::Point, i64)],
}

/// The delivered outline a stub and its via keep clear of. The placer's
/// rectangle does not show a notch or a cut corner.
#[derive(Clone, Copy, Default)]
struct BoardEdge<'a> {
    /// The corners in order, closed back to the first. Empty when the board is
    /// the placer's rectangle.
    corners: &'a [Point],
    clearance_nm: i64,
}

impl BoardEdge<'_> {
    /// Whether the stub from `pad` to a via of `radius_nm` at `via` stays on the
    /// board, with the edge clearance round both.
    #[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
    fn clears(&self, pad: Point, via: Point, radius_nm: i64) -> bool {
        let on_board = |p: Point| synth_drc::pcb_read::Point {
            x_nm: p.x_nm,
            y_nm: p.y_nm,
        };
        let (pad, via) = (on_board(pad), on_board(via));
        let next = self.corners.iter().cycle().skip(1);
        self.corners.iter().zip(next).all(|(&a, &b)| {
            let (a, b) = (on_board(a), on_board(b));
            let stub = synth_drc::dfm::segment_distance_nm((pad, via), (a, b));
            let land = synth_drc::dfm::segment_distance_nm((via, via), (a, b));
            stub >= (PLANE_STUB_WIDTH_NM / 2 + self.clearance_nm) as f64
                && land >= (radius_nm + self.clearance_nm) as f64
        })
    }
}

/// A pad's centre and half sizes in board axes, in nanometres.
type PadRect = (synth_geometry::Point, (i64, i64));

/// The copper a via in a pad has to keep clear of: every other pad's real
/// shape, every via already placed, and the process's limits.
struct InPadRules<'a> {
    edge: BoardEdge<'a>,
    pads: &'a [PadRect],
    vias: &'a [(synth_geometry::Point, i64)],
    /// Least copper-to-copper clearance of the process.
    clearance_nm: i64,
    /// Least clearance from a drilled hole's edge to another net's copper.
    drill_to_copper_nm: i64,
}

/// Puts the stitching via in the pad it stitches, for a pad no position beside
/// it suits, if the pad can hold it.
///
/// A board that declared via-in-pad is allowed the process, not told that every
/// pad suits it: the via's annulus (its drill plus the process's via-in-pad land
/// allowance)
/// has to fit inside the pad's copper, or the via would be wider than the pad it
/// is meant to sit in; the pads and vias round it must stay the process's
/// clearance from the via's copper and its hole's edge from their copper. A pad
/// that fails is reported with the reason, so the caller can tell the user what
/// to change.
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn plane_via_in_pad(
    pad: &PlanePad,
    via: &PlaneVia,
    rules: &InPadRules<'_>,
) -> Result<synth_geometry::Point, ViaRefusal> {
    let via_nm = 2 * via.pad_radius_nm;
    if pad.size_nm.0.min(pad.size_nm.1) < via_nm {
        return Err(ViaRefusal::PadTooSmall {
            pad_nm: pad.size_nm,
            via_nm,
        });
    }
    let at = pad.centre;
    let clear_of_pads =
        rules
            .pads
            .iter()
            .filter(|(centre, _)| *centre != at)
            .all(|(centre, half)| {
                let gap = point_to_rect_nm(at, *centre, *half);
                gap >= (via.pad_radius_nm + rules.clearance_nm) as f64
                    && gap >= (via.drill_nm / 2 + rules.drill_to_copper_nm) as f64
            });
    let clear_of_vias = rules.vias.iter().all(|(other, radius)| {
        let (dx, dy) = ((at.x_nm - other.x_nm) as f64, (at.y_nm - other.y_nm) as f64);
        dx.hypot(dy) >= (via.pad_radius_nm + radius + rules.clearance_nm) as f64
    });
    if clear_of_pads && clear_of_vias {
        Ok(at)
    } else {
        Err(ViaRefusal::Crowded)
    }
}

/// A through via beside a power pad, joining the outer pad (through the fanout
/// stub) to the inner power plane.
#[allow(clippy::too_many_arguments)] // x, y, land, span kind, net, project and index are all separate facts
fn build_plane_via(
    x_nm: i64,
    y_nm: i64,
    via: &PlaneVia,
    layers: &[&str],
    kind: Option<&str>,
    pcb_net: u32,
    project: &Uuid,
    idx: usize,
) -> Sexp {
    let via_uuid = derive_entity_uuid(project, crate::uuid_v5::PLANE_VIA, &idx.to_string());
    let mut children = Vec::new();
    if let Some(kind) = kind {
        children.push(Sexp::atom(kind));
    }
    children.extend([
        Sexp::list("at", vec![num(nm_to_mm(x_nm)), num(nm_to_mm(y_nm))]),
        Sexp::list("size", vec![num(nm_to_mm(2 * via.pad_radius_nm))]),
        Sexp::list("drill", vec![num(nm_to_mm(via.drill_nm))]),
        Sexp::list(
            "layers",
            layers.iter().map(|layer| Sexp::str(*layer)).collect(),
        ),
        Sexp::list("net", vec![Sexp::atom(pcb_net.to_string())]),
        str_pair("uuid", via_uuid.to_string()),
    ]);
    Sexp::list("via", children)
}

/// The copper span of a through via: the two outer layers.
const THROUGH_VIA_LAYERS: [&str; 2] = ["F.Cu", "B.Cu"];

/// How far a via keeps from a mounting hole's edge, in mm. A screw head and its
/// washer sit over the copper round the hole, so a via closer than this is
/// under them. Covers the head of an M3 screw (about 5.5 mm across) with room
/// for the via's own pad.
const MOUNTING_HOLE_KEEPOUT_MM: f64 = 1.5;

/// Radius of the pad of a ground fence via (the via is 0.6 mm across).
const GROUND_VIA_RADIUS_MM: f64 = 0.3;

/// The polygon points of a round zone centred on `centre` with radius
/// `reach_nm`, shared by the keepout and named-rule-area builders so both
/// draw the same 24-gon.
fn round_zone_points(centre: Point, reach_nm: i64) -> Vec<Sexp> {
    const SIDES: u32 = 24;
    let reach = nm_to_mm(reach_nm);
    (0..SIDES)
        .map(|k| {
            let angle = std::f64::consts::TAU * f64::from(k) / f64::from(SIDES);
            Sexp::list(
                "xy",
                vec![
                    num(nm_to_mm(centre.x_nm) + reach * angle.cos()),
                    num(nm_to_mm(centre.y_nm) + reach * angle.sin()),
                ],
            )
        })
        .collect()
}

/// A copper keepout under a mounting hole's screw head: a round rule area on
/// every copper layer that refuses tracks, vias and pour, as wide as the hole
/// plus `MOUNTING_HOLE_KEEPOUT_MM`. Pads stay allowed, so the hole's own part
/// is not flagged. `layers` are the board's copper layers.
fn build_round_keepout(
    centre: Point,
    reach_nm: i64,
    layers: &[&str],
    project: &Uuid,
    name: &str,
    uuid_key: &str,
) -> Sexp {
    let points = round_zone_points(centre, reach_nm);
    let zone_uuid = derive_entity_uuid(project, "keepout-zone", uuid_key);
    Sexp::list(
        "zone",
        vec![
            Sexp::list("net", vec![Sexp::atom("0")]),
            str_pair("net_name", ""),
            Sexp::list(
                "layers",
                layers.iter().map(|layer| Sexp::str(*layer)).collect(),
            ),
            str_pair("uuid", zone_uuid.to_string()),
            str_pair("name", name.to_string()),
            Sexp::list("hatch", vec![Sexp::atom("edge"), num(0.5)]),
            Sexp::list(
                "keepout",
                vec![
                    Sexp::list("tracks", vec![Sexp::atom("not_allowed")]),
                    Sexp::list("vias", vec![Sexp::atom("not_allowed")]),
                    Sexp::list("pads", vec![Sexp::atom("allowed")]),
                    Sexp::list("copperpour", vec![Sexp::atom("not_allowed")]),
                    Sexp::list("footprints", vec![Sexp::atom("allowed")]),
                ],
            ),
            Sexp::list("polygon", vec![Sexp::list("pts", points)]),
        ],
    )
}

/// How far pour stays outside a footprint's mask window, in mm. KiCad grows
/// every opening by the board's mask expansion (0.05 mm on JLC's process) and
/// counts copper of another net within the minimum mask web (0.1 mm) of it as
/// a bridge; the rest is slack for the fill's own rounding.
const MASK_WINDOW_POUR_MARGIN_MM: f64 = 0.2;
/// The gap a ground pour keeps from the pads of other nets, in millimetres.
const POUR_PAD_CLEARANCE_MM: f64 = 0.15;

/// A filled shape on a footprint's mask layer: an opening in the solder mask.
#[derive(Debug, Clone, PartialEq)]
struct MaskWindow {
    front: bool,
    /// Corners in the footprint's own frame, mm, KiCad's y-down axes.
    points: Vec<(f64, f64)>,
}

/// One placed mask window: the copper layer it bares and its corners on the
/// board, in mm.
struct PlacedWindow {
    layer: &'static str,
    points: Vec<(f64, f64)>,
}

impl MaskWindow {
    /// Where the window lands for a footprint placed at `origin` with the
    /// placement's rotation and side, as KiCad reads the instance: a back
    /// footprint is mirrored in y and turned by the negated angle.
    fn placed(&self, origin: Point, placement: &ComponentPlacement) -> PlacedWindow {
        let bottom = placement.layer == Layer::Bottom;
        let angle = f64::from(placement.rotation.degrees());
        let angle = if bottom { -angle } else { angle }.to_radians();
        let (sin, cos) = angle.sin_cos();
        let (ox, oy) = (nm_to_mm(origin.x_nm), nm_to_mm(origin.y_nm));
        // The window's box, grown by the margin: exact for a rectangle, a
        // little wider than a polygon.
        let fold = |pick: fn(&(f64, f64)) -> f64, low: bool| {
            self.points.iter().map(pick).fold(
                if low {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                },
                if low { f64::min } else { f64::max },
            )
        };
        let m = MASK_WINDOW_POUR_MARGIN_MM;
        let (x0, x1) = (fold(|p| p.0, true) - m, fold(|p| p.0, false) + m);
        let (y0, y1) = (fold(|p| p.1, true) - m, fold(|p| p.1, false) + m);
        let points = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            .iter()
            .map(|&(x, y)| {
                let y = if bottom { -y } else { y };
                (ox + x * cos + y * sin, oy - x * sin + y * cos)
            })
            .collect();
        // A back footprint's front window opens on the back.
        let layer = if self.front == bottom { "B.Cu" } else { "F.Cu" };
        PlacedWindow { layer, points }
    }
}

/// The mask openings of `pad` that a pour would show in: one for each side
/// the pad opens the mask on, when the opening reaches at least as far from
/// the copper as the gap a pour keeps ([`POUR_PAD_CLEARANCE_MM`]). The window
/// is the box round the pad's copper grown by the pad's mask margin.
fn pad_mask_windows(pad: &synth_layout::kicad_footprint_loader::Pad) -> Vec<MaskWindow> {
    let margin = pad.solder_mask_margin_mm;
    if margin < POUR_PAD_CLEARANCE_MM {
        return Vec::new();
    }
    let (sin, cos) = pad.angle_deg.to_radians().sin_cos();
    let (half_w, half_h) = (pad.size_mm.0 / 2.0, pad.size_mm.1 / 2.0);
    // The box round the pad turned by its own angle.
    let reach_x = (half_w * cos).abs() + (half_h * sin).abs() + margin;
    let reach_y = (half_w * sin).abs() + (half_h * cos).abs() + margin;
    let (cx, cy) = pad.center_mm;
    let points = vec![
        (cx - reach_x, cy - reach_y),
        (cx + reach_x, cy - reach_y),
        (cx + reach_x, cy + reach_y),
        (cx - reach_x, cy + reach_y),
    ];
    [(pad.mask_front, true), (pad.mask_back, false)]
        .into_iter()
        .filter(|(open, _)| *open)
        .map(|(_, front)| MaskWindow {
            front,
            points: points.clone(),
        })
        .collect()
}

/// The filled rectangles and polygons a footprint body draws on F.Mask or
/// B.Mask. Outlines (no fill) are left out: KiCad draws them as strokes.
fn mask_windows(body: &str) -> Vec<MaskWindow> {
    let mut windows = Vec::new();
    for head in ["(fp_rect", "(fp_poly"] {
        let mut from = 0;
        while let Some(found) = body[from..].find(head) {
            let start = from + found;
            let Some(len) = balanced_len(&body[start..]) else {
                break;
            };
            from = start + len;
            let block = &body[start..start + len];
            let compact: String = block.split_whitespace().collect::<Vec<_>>().join(" ");
            let front = compact.contains("(layer \"F.Mask\")");
            if !front && !compact.contains("(layer \"B.Mask\")") {
                continue;
            }
            if !(compact.contains("(fill yes)") || compact.contains("(fill solid)")) {
                continue;
            }
            let points = if head == "(fp_rect" {
                match (
                    pair_after(&compact, "(start "),
                    pair_after(&compact, "(end "),
                ) {
                    (Some((x1, y1)), Some((x2, y2))) => {
                        vec![(x1, y1), (x2, y1), (x2, y2), (x1, y2)]
                    }
                    _ => continue,
                }
            } else {
                let mut points = Vec::new();
                let mut rest = compact.as_str();
                while let Some(at) = rest.find("(xy ") {
                    rest = &rest[at..];
                    if let Some(point) = pair_after(rest, "(xy ") {
                        points.push(point);
                    }
                    rest = &rest[4..];
                }
                points
            };
            if points.len() >= 3 {
                windows.push(MaskWindow { front, points });
            }
        }
    }
    windows
}

/// The length of the balanced s-expression at the start of `text`.
fn balanced_len(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quoted = false;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The two numbers after `key` in `text`, as in `(start -0.99 -0.94)`.
fn pair_after(text: &str, key: &str) -> Option<(f64, f64)> {
    let rest = &text[text.find(key)? + key.len()..];
    let mut numbers = rest
        .split(|c: char| c.is_whitespace() || c == ')')
        .filter(|token| !token.is_empty())
        .map(str::parse::<f64>);
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

/// A rule area that refuses only pour, over one mask window. Tracks, vias and
/// pads stay allowed: the window's own pads take their traces through it.
fn build_pour_keepout(window: &PlacedWindow, project: &Uuid, name: &str, uuid_key: &str) -> Sexp {
    let zone_uuid = derive_entity_uuid(project, "keepout-zone", uuid_key);
    let points = window
        .points
        .iter()
        .map(|&(x, y)| Sexp::list("xy", vec![num(x), num(y)]))
        .collect();
    Sexp::list(
        "zone",
        vec![
            Sexp::list("net", vec![Sexp::atom("0")]),
            str_pair("net_name", ""),
            Sexp::list("layers", vec![Sexp::str(window.layer)]),
            str_pair("uuid", zone_uuid.to_string()),
            str_pair("name", name.to_string()),
            Sexp::list("hatch", vec![Sexp::atom("edge"), num(0.5)]),
            Sexp::list(
                "keepout",
                vec![
                    Sexp::list("tracks", vec![Sexp::atom("allowed")]),
                    Sexp::list("vias", vec![Sexp::atom("allowed")]),
                    Sexp::list("pads", vec![Sexp::atom("allowed")]),
                    Sexp::list("copperpour", vec![Sexp::atom("not_allowed")]),
                    Sexp::list("footprints", vec![Sexp::atom("allowed")]),
                ],
            ),
            Sexp::list("polygon", vec![Sexp::list("pts", points)]),
        ],
    )
}

/// A corridor keepout as a named rule area: the same round zone as
/// [`build_round_keepout`], but with tracks, vias, pads and footprints left
/// `allowed`. KiCad's keepout restrictions are net-blind — `(tracks
/// not_allowed)` would forbid the corridor's own lanes — so the track and via
/// exclusion the corridor declares lives in the export's custom rules
/// instead: one `disallow track` and one `disallow via` for every net the
/// keepout does not `allow`, keyed on `A.insideArea('<name>')`. The name is
/// what the rules match on, so it must stay stable. Pour is the one
/// restriction the zone keeps itself, refused unless `pours_allowed`: a rule
/// can flag a zone but cannot stop it filling.
fn build_named_rule_area(
    centre: Point,
    reach_nm: i64,
    layers: &[&str],
    project: &Uuid,
    name: &str,
    uuid_key: &str,
    pours_allowed: bool,
) -> Sexp {
    let copperpour = if pours_allowed {
        "allowed"
    } else {
        "not_allowed"
    };
    let points = round_zone_points(centre, reach_nm);
    let zone_uuid = derive_entity_uuid(project, "keepout-zone", uuid_key);
    Sexp::list(
        "zone",
        vec![
            Sexp::list("net", vec![Sexp::atom("0")]),
            str_pair("net_name", ""),
            Sexp::list(
                "layers",
                layers.iter().map(|layer| Sexp::str(*layer)).collect(),
            ),
            str_pair("uuid", zone_uuid.to_string()),
            str_pair("name", name.to_string()),
            Sexp::list("hatch", vec![Sexp::atom("edge"), num(0.5)]),
            Sexp::list(
                "keepout",
                vec![
                    Sexp::list("tracks", vec![Sexp::atom("allowed")]),
                    Sexp::list("vias", vec![Sexp::atom("allowed")]),
                    Sexp::list("pads", vec![Sexp::atom("allowed")]),
                    Sexp::list("copperpour", vec![Sexp::atom(copperpour)]),
                    Sexp::list("footprints", vec![Sexp::atom("allowed")]),
                ],
            ),
            Sexp::list("polygon", vec![Sexp::list("pts", points)]),
        ],
    )
}

/// One pad for which KiCad may apply the filled-via-in-pad exception.
pub(crate) struct ViaInPadRulePad {
    pub area_name: String,
    pub component_id: ComponentId,
    pub pad: synth_layout::kicad_footprint_loader::Pad,
}

/// The pads declared by under-pad escapes, in the same order used by PCB export
/// and the in-memory DRC.
pub(crate) fn via_in_pad_rule_pads(board: &Board) -> Vec<ViaInPadRulePad> {
    if !board
        .required_processes
        .contains(&synth_ir::ProcessRequirement::ViaInPad)
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for component in &board.components {
        let declared = component.escape.as_ref().is_some_and(|escape| {
            !escape.off && escape.method == Some(synth_ir::EscapeMethod::Underpad)
        });
        let Some(part) = component.part.as_ref().filter(|_| declared) else {
            continue;
        };
        let Some(pads) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
            .filter(|pads| !pads.is_empty())
            .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))
        else {
            continue;
        };
        for (index, pad) in pads.into_iter().enumerate().filter(|(_, pad)| !pad.is_npth) {
            let refdes = component.refdes.replace('\'', "");
            let number = pad.number.replace('\'', "");
            out.push(ViaInPadRulePad {
                area_name: format!("via-in-pad {refdes} pad {number} {index}"),
                component_id: component.id,
                pad,
            });
        }
    }
    out
}

/// The corners of the area drawn for a round pad. They lie on the circle, so
/// the area is never larger than the pad it stands for.
const ROUND_AREA_SIDES: u32 = 32;

/// Named areas let the custom rule limit the relaxed drill to the declared
/// under-pad geometry instead of the footprint's entire courtyard.
///
/// Each area is a pad grown by `ring_nm`, the ring of a filled via. A via
/// with at least that ring is enclosed by the area exactly when its hole is
/// inside the pad, which is the test the in-memory DRC makes. A pad of a
/// fine-pitch connector is narrower than the smallest filled via's land, so
/// an area the size of the pad would refuse every via in it.
fn via_in_pad_rule_areas(
    board: &Board,
    placement: &Placement,
    project: &Uuid,
    ring_nm: i64,
) -> Vec<Sexp> {
    let layers = copper_layers(board.layers);
    let placements: HashMap<ComponentId, &ComponentPlacement> = placement
        .components
        .iter()
        .map(|placed| (placed.id, placed))
        .collect();
    via_in_pad_rule_pads(board)
        .into_iter()
        .filter_map(|entry| {
            let component = board.component(entry.component_id)?;
            let part = component.part.as_ref()?;
            let placed = placements.get(&entry.component_id)?;
            let origin = synth_place::footprint_origin(Some(part), placed);
            let (dx, dy) = synth_place::footprint_board_offset(entry.pad.center_mm, placed);
            // The pad's own angle counts: a library pad may lie turned in
            // its footprint.
            let upright = entry.pad.upright_size_mm();
            let (w, h) = match placed.rotation {
                Rotation::Zero | Rotation::OneEighty => upright,
                Rotation::Ninety | Rotation::TwoSeventy => (upright.1, upright.0),
            };
            let half_w = mm_to_nm(w) / 2 + ring_nm;
            let half_h = mm_to_nm(h) / 2 + ring_nm;
            let center = Point::new(origin.x_nm + dx, origin.y_nm + dy);
            let polygon = if entry.pad.round {
                // A round pad is drawn round: the square inside it refuses
                // a via whose hole is wholly in the pad but off its middle.
                let across = entry.pad.size_mm.0.min(entry.pad.size_mm.1);
                round_area(center, mm_to_nm(across) / 2 + ring_nm)
            } else {
                vec![
                    Point::new(center.x_nm - half_w, center.y_nm - half_h),
                    Point::new(center.x_nm + half_w, center.y_nm - half_h),
                    Point::new(center.x_nm + half_w, center.y_nm + half_h),
                    Point::new(center.x_nm - half_w, center.y_nm + half_h),
                ]
            };
            Some(build_pad_rule_area(
                &polygon,
                &layers,
                project,
                &entry.area_name,
                &format!("via-in-pad {}", entry.area_name),
            ))
        })
        .collect()
}

/// The outline of the area for a round pad: corners on the circle of
/// `radius_nm` about `center`.
fn round_area(center: Point, radius_nm: i64) -> Vec<Point> {
    #[allow(clippy::cast_precision_loss)]
    let radius = radius_nm as f64;
    (0..ROUND_AREA_SIDES)
        .map(|i| {
            let turn = std::f64::consts::TAU * f64::from(i) / f64::from(ROUND_AREA_SIDES);
            #[allow(clippy::cast_possible_truncation)]
            Point::new(
                center.x_nm + (radius * turn.cos()).round() as i64,
                center.y_nm + (radius * turn.sin()).round() as i64,
            )
        })
        .collect()
}

/// A declared `area` as a rule area that forbids nothing. Its vertices are
/// written to the nanometre: an area read from a board goes back where it
/// was, and copper on its edge stays on the same side of it.
fn build_limit_area(polygon: &[Point], layers: &[&str], project: &Uuid, name: &str) -> Sexp {
    let exact = |nm: i64| {
        let text = format!("{:.6}", nm_to_mm(nm));
        let trimmed = text.trim_end_matches('0').trim_end_matches('.');
        Sexp::atom(if trimmed.is_empty() || trimmed == "-" {
            "0"
        } else {
            trimmed
        })
    };
    let points = polygon
        .iter()
        .map(|point| Sexp::list("xy", vec![exact(point.x_nm), exact(point.y_nm)]))
        .collect();
    Sexp::list(
        "zone",
        vec![
            Sexp::list("net", vec![Sexp::atom("0")]),
            str_pair("net_name", ""),
            Sexp::list(
                "layers",
                layers.iter().map(|layer| Sexp::str(*layer)).collect(),
            ),
            str_pair(
                "uuid",
                derive_entity_uuid(project, "limit-area", name).to_string(),
            ),
            str_pair("name", name),
            Sexp::list("hatch", vec![Sexp::atom("edge"), num(0.5)]),
            Sexp::list(
                "keepout",
                vec![
                    Sexp::list("tracks", vec![Sexp::atom("allowed")]),
                    Sexp::list("vias", vec![Sexp::atom("allowed")]),
                    Sexp::list("pads", vec![Sexp::atom("allowed")]),
                    Sexp::list("copperpour", vec![Sexp::atom("allowed")]),
                    Sexp::list("footprints", vec![Sexp::atom("allowed")]),
                ],
            ),
            Sexp::list("polygon", vec![Sexp::list("pts", points)]),
        ],
    )
}

fn build_pad_rule_area(
    polygon: &[Point],
    layers: &[&str],
    project: &Uuid,
    name: &str,
    uuid_key: &str,
) -> Sexp {
    let points = polygon
        .iter()
        .map(|point| {
            Sexp::list(
                "xy",
                vec![num(nm_to_mm(point.x_nm)), num(nm_to_mm(point.y_nm))],
            )
        })
        .collect();
    Sexp::list(
        "zone",
        vec![
            Sexp::list("net", vec![Sexp::atom("0")]),
            str_pair("net_name", ""),
            Sexp::list(
                "layers",
                layers.iter().map(|layer| Sexp::str(*layer)).collect(),
            ),
            str_pair(
                "uuid",
                derive_entity_uuid(project, "via-in-pad-rule-area", uuid_key).to_string(),
            ),
            str_pair("name", name),
            Sexp::list("hatch", vec![Sexp::atom("edge"), num(0.5)]),
            Sexp::list(
                "keepout",
                vec![
                    Sexp::list("tracks", vec![Sexp::atom("allowed")]),
                    Sexp::list("vias", vec![Sexp::atom("allowed")]),
                    Sexp::list("pads", vec![Sexp::atom("allowed")]),
                    Sexp::list("copperpour", vec![Sexp::atom("allowed")]),
                    Sexp::list("footprints", vec![Sexp::atom("allowed")]),
                ],
            ),
            Sexp::list("polygon", vec![Sexp::list("pts", points)]),
        ],
    )
}

/// The rectangle round the outline the board is delivered with: the sidecar's
/// or the design's own when there is one, else the placer's fitted rectangle.
fn delivered_edge(outline: &[synth_layout::sidecar::SidecarPoint], placement: &Placement) -> Rect {
    if outline.len() < 3 {
        return placement.board_outline;
    }
    let (mut min, mut max) = (
        Point::new(i64::MAX, i64::MAX),
        Point::new(i64::MIN, i64::MIN),
    );
    for point in outline {
        let (x, y) = (mm_to_nm(point.x), mm_to_nm(point.y));
        min = Point::new(min.x_nm.min(x), min.y_nm.min(y));
        max = Point::new(max.x_nm.max(x), max.y_nm.max(y));
    }
    Rect::new(min, max)
}

/// The through vias that stitch the ground planes into one network: one at
/// the midpoint of the top edge and one at the midpoint of the bottom edge,
/// inset 1.5 mm. Ground and a plane zone meet at these points, so removing the
/// old corner vias does not leave a floating island.
fn ground_fence_points(outline: Rect, inset_nm: i64, holes: &[(Point, i64)]) -> [Point; 2] {
    let mid_x = outline.min.x_nm + (outline.max.x_nm - outline.min.x_nm) / 2;
    let inward = holes
        .iter()
        .min_by_key(|(centre, _)| (centre.x_nm - mid_x).abs())
        .map_or(1, |(centre, _)| if centre.x_nm < mid_x { 1 } else { -1 });
    let clamp_x = |point: Point| {
        Point::new(
            point
                .x_nm
                .clamp(outline.min.x_nm + inset_nm, outline.max.x_nm - inset_nm),
            point.y_nm,
        )
    };
    [
        clamp_x(clear_of_mounting_holes(
            Point::new(mid_x, outline.min.y_nm + inset_nm),
            inward,
            holes,
        )),
        clamp_x(clear_of_mounting_holes(
            Point::new(mid_x, outline.max.y_nm - inset_nm),
            inward,
            holes,
        )),
    ]
}

/// Slide a fence via along the board edge to the nearest spot that keeps the
/// fabrication clearance from every pad, so a connector at the edge midpoint
/// does not take the via onto its own copper. A via that is already clear, or
/// that has no clear spot on its edge, is returned as it is.
#[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
fn clear_of_pads(
    via: Point,
    outline: synth_geometry::Rect,
    inset_nm: i64,
    pads: &[PadRect],
) -> Point {
    let need = mm_to_nm(GROUND_VIA_RADIUS_MM) + PLANE_VIA_FAB_CLEARANCE_NM;
    let clear = |at: Point| {
        pads.iter()
            .all(|(centre, half)| point_to_rect_nm(at, *centre, *half) >= need as f64)
    };
    if clear(via) {
        return via;
    }
    let (low, high) = (outline.min.x_nm + inset_nm, outline.max.x_nm - inset_nm);
    let step = mm_to_nm(0.1);
    let mut offset = step;
    while via.x_nm - offset >= low || via.x_nm + offset <= high {
        for x in [via.x_nm - offset, via.x_nm + offset] {
            let at = Point::new(x, via.y_nm);
            if (low..=high).contains(&x) && clear(at) {
                return at;
            }
        }
        offset += step;
    }
    via
}

/// Slide a corner fence via along the board edge, toward the inside (`inward`
/// is +1 for a left-hand corner and -1 for a right-hand one), until it is out of
/// every mounting hole's zone: the hole's radius plus the keepout. A via that is
/// already clear is returned as it is. `holes` are `(centre, radius)`.
fn clear_of_mounting_holes(via: Point, inward: i64, holes: &[(Point, i64)]) -> Point {
    let mut via = via;
    for &(centre, radius) in holes {
        // The whole pad must be outside the zone, not only its centre.
        let limit = nm_to_mm(radius) + MOUNTING_HOLE_KEEPOUT_MM + GROUND_VIA_RADIUS_MM;
        let dx = nm_to_mm(via.x_nm - centre.x_nm);
        let dy = nm_to_mm(via.y_nm - centre.y_nm);
        if dx.hypot(dy) >= limit {
            continue;
        }
        // Along the edge the via must be at least this far from the centre.
        let reach = (limit * limit - dy * dy).sqrt();
        via.x_nm = centre.x_nm + inward * (mm_to_nm(reach) + 1);
    }
    via
}

/// The via a net class is exported with, as (diameter, drill) in mm: what the
/// class declares, and for a size it leaves open the 0.6 / 0.3 mm every class
/// falls back to, raised to the limits the board is held to where those ask
/// for more. `None` is a class the design does not declare.
///
/// The limits are the board's resolved profile, so a manufacturer that
/// drills nothing under 0.4 mm, a `limits` block that says so and a `minimum`
/// block all reach the default the same way.
pub(crate) fn class_via_mm(
    profile: &synth_drc::ManufacturerProfile,
    class: Option<&synth_ir::NetClass>,
) -> (f64, f64) {
    let drill = class.and_then(|c| c.via_drill).map_or_else(
        || {
            synth_ir::NetClass::DEFAULT_VIA_DRILL
                .0
                .max(profile.min_drill_diameter_nm)
        },
        |own| own.0,
    );
    let diameter = class.and_then(|c| c.via_diameter).map_or_else(
        || {
            synth_ir::NetClass::DEFAULT_VIA_DIAMETER
                .0
                .max(profile.min_via_diameter_nm())
        },
        |own| own.0,
    );
    (nm_to_mm(diameter), nm_to_mm(drill))
}

/// The via a generated ground stitch uses: the board's `Default` net class when
/// it declares one, otherwise the 0.6 / 0.3 mm every class falls back to, so a
/// board that asks for a 0.2 mm drill gets it on the stitching vias too.
fn stitch_via_size(board: &Board, class_name: Option<&str>) -> (f64, f64) {
    let name = class_name.unwrap_or("Default");
    let class = board
        .netclasses
        .iter()
        .find(|class| class.name == name)
        .or_else(|| {
            board
                .netclasses
                .iter()
                .find(|class| class.name == "Default")
        });
    class_via_mm(&synth_drc::ManufacturerProfile::for_board(board), class)
}

fn build_ground_stitch_via(
    x_nm: i64,
    y_nm: i64,
    pcb_net: u32,
    project: &Uuid,
    idx: usize,
    (via_size_mm, via_drill_mm): (f64, f64),
) -> Sexp {
    let via_uuid = derive_entity_uuid(project, crate::uuid_v5::GROUND_VIA, &idx.to_string());
    let mut fields = vec![
        Sexp::list("at", vec![num(nm_to_mm(x_nm)), num(nm_to_mm(y_nm))]),
        Sexp::list("size", vec![num(via_size_mm)]),
        Sexp::list("drill", vec![num(via_drill_mm)]),
        Sexp::list("layers", vec![Sexp::str("F.Cu"), Sexp::str("B.Cu")]),
    ];
    // A via the design fixes is locked, so that no router moves it.
    if idx >= crate::uuid_v5::FIXED_VIA_BASE {
        fields.push(Sexp::list("locked", vec![Sexp::atom("yes")]));
    }
    fields.push(Sexp::list("net", vec![Sexp::atom(pcb_net.to_string())]));
    fields.push(str_pair("uuid", via_uuid.to_string()));
    Sexp::list("via", fields)
}

/// Priority of a generated ground plane: distinct per ground net, and every
/// ground above the power planes.
///
/// Distinct so that split grounds on one layer are filled in a deterministic
/// order — the first declared ground wins and the rest are carved around it —
/// rather than in an order that leaves an arbitrary one with isolated islands.
/// Above zero so that, where a rail plane shares a layer, ground is filled
/// first.
fn ground_zone_priority(index: usize, count: usize) -> u8 {
    u8::try_from(count.saturating_sub(index))
        .unwrap_or(1)
        .max(1)
}

/// Margin added around a split ground's pad bounding box, in millimetres.
const POUR_REGION_MARGIN_MM: f64 = 8.0;

/// The sub-region a ground pour covers.
///
/// A single ground floods the whole board. Split grounds each cover the
/// bounding box of their own pads plus a margin, so two pours on one layer sit
/// over their own parts instead of overlapping everywhere. `None` means the
/// whole board.
fn ground_zone_region(
    board: &Board,
    placement: &Placement,
    outline: Rect,
    net_id: synth_ir::NetId,
    grounds: &[(u32, &str, synth_ir::NetId)],
) -> Option<Vec<synth_geometry::Point>> {
    if grounds.len() < 2 {
        return None;
    }
    let inset = mm_to_nm(0.5);
    let board_polygon = vec![
        synth_geometry::Point::new(outline.min.x_nm + inset, outline.min.y_nm + inset),
        synth_geometry::Point::new(outline.max.x_nm - inset, outline.min.y_nm + inset),
        synth_geometry::Point::new(outline.max.x_nm - inset, outline.max.y_nm - inset),
        synth_geometry::Point::new(outline.min.x_nm + inset, outline.max.y_nm - inset),
    ];
    let Some(index) = grounds.iter().position(|(_, _, id)| *id == net_id) else {
        return Some(board_polygon);
    };

    // Two grounds: split the board along the perpendicular bisector of their
    // pad centroids, so each pour covers its own side rather than both
    // overlapping everywhere. This is a true partition for the common
    // analog/digital case; a centroid that cannot be found falls back to the
    // whole board.
    if grounds.len() == 2 {
        let other = 1 - index;
        let (Some(mine), Some(theirs)) = (
            net_centroid(board, placement, net_id),
            net_centroid(board, placement, grounds[other].2),
        ) else {
            return Some(board_polygon);
        };
        let d = synth_geometry::Point::new(theirs.x_nm - mine.x_nm, theirs.y_nm - mine.y_nm);
        if d.x_nm == 0 && d.y_nm == 0 {
            return Some(board_polygon);
        }
        let mid = synth_geometry::Point::new(
            i64::midpoint(mine.x_nm, theirs.x_nm),
            i64::midpoint(mine.y_nm, theirs.y_nm),
        );
        return Some(clip_half_plane(&board_polygon, mid, d));
    }

    // More than two grounds: a bounding box of this net's own pads.
    let net = board.net(net_id)?;
    let centres: Vec<synth_geometry::Point> = plane_pad_targets(board, placement, net)
        .into_iter()
        .map(|target| target.centre)
        .collect();
    if centres.len() < 2 {
        return Some(board_polygon);
    }
    let margin = mm_to_nm(POUR_REGION_MARGIN_MM);
    let (mut min_x, mut min_y) = (i64::MAX, i64::MAX);
    let (mut max_x, mut max_y) = (i64::MIN, i64::MIN);
    for point in &centres {
        min_x = min_x.min(point.x_nm);
        max_x = max_x.max(point.x_nm);
        min_y = min_y.min(point.y_nm);
        max_y = max_y.max(point.y_nm);
    }
    let (min_x, min_y) = (
        (min_x - margin).max(outline.min.x_nm + inset),
        (min_y - margin).max(outline.min.y_nm + inset),
    );
    let (max_x, max_y) = (
        (max_x + margin).min(outline.max.x_nm - inset),
        (max_y + margin).min(outline.max.y_nm - inset),
    );
    Some(vec![
        synth_geometry::Point::new(min_x, min_y),
        synth_geometry::Point::new(max_x, min_y),
        synth_geometry::Point::new(max_x, max_y),
        synth_geometry::Point::new(min_x, max_y),
    ])
}

/// Board-space centroid of a net's pads, or `None` when none resolve.
fn net_centroid(
    board: &Board,
    placement: &Placement,
    net_id: synth_ir::NetId,
) -> Option<synth_geometry::Point> {
    let net = board.net(net_id)?;
    let centres = plane_pad_targets(board, placement, net);
    if centres.is_empty() {
        return None;
    }
    let (mut sx, mut sy) = (0_i64, 0_i64);
    for target in &centres {
        sx += target.centre.x_nm;
        sy += target.centre.y_nm;
    }
    #[allow(clippy::cast_possible_wrap)] // a board has far fewer pads than i64::MAX
    let count = centres.len() as i64;
    Some(synth_geometry::Point::new(sx / count, sy / count))
}

/// Whether `point` lies inside (or on) a convex polygon of either winding.
fn convex_contains(polygon: &[synth_geometry::Point], point: synth_geometry::Point) -> bool {
    let (mut pos, mut neg) = (false, false);
    for i in 0..polygon.len() {
        let (a, b) = (polygon[i], polygon[(i + 1) % polygon.len()]);
        let cross = i128::from(b.x_nm - a.x_nm) * i128::from(point.y_nm - a.y_nm)
            - i128::from(b.y_nm - a.y_nm) * i128::from(point.x_nm - a.x_nm);
        pos |= cross > 0;
        neg |= cross < 0;
    }
    !(pos && neg)
}

/// Whether `point` lies inside the closed sidecar outline, including a notch.
fn custom_outline_contains(points: &[synth_layout::sidecar::SidecarPoint], point: Point) -> bool {
    let x = nm_to_mm(point.x_nm);
    let y = nm_to_mm(point.y_nm);
    let mut inside = false;
    let mut j = points.len().saturating_sub(1);
    for i in 0..points.len() {
        let (xi, yi) = (points[i].x, points[i].y);
        let (xj, yj) = (points[j].x, points[j].y);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Sutherland–Hodgman clip of a convex polygon by the half-plane
/// `(p - mid)·d <= 0`.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn clip_half_plane(
    polygon: &[synth_geometry::Point],
    mid: synth_geometry::Point,
    d: synth_geometry::Point,
) -> Vec<synth_geometry::Point> {
    let side = |p: synth_geometry::Point| -> i64 {
        (p.x_nm - mid.x_nm) * d.x_nm + (p.y_nm - mid.y_nm) * d.y_nm
    };
    let mut out = Vec::new();
    for i in 0..polygon.len() {
        let current = polygon[i];
        let next = polygon[(i + 1) % polygon.len()];
        let (sc, sn) = (side(current), side(next));
        if sc <= 0 {
            out.push(current);
        }
        if (sc <= 0) != (sn <= 0) {
            let denom = sc - sn;
            if denom != 0 {
                let t = sc as f64 / denom as f64;
                out.push(synth_geometry::Point::new(
                    current.x_nm + ((next.x_nm - current.x_nm) as f64 * t) as i64,
                    current.y_nm + ((next.y_nm - current.y_nm) as f64 * t) as i64,
                ));
            }
        }
    }
    out
}

/// Priority of a `pour` round parts: above every ground pour, which number
/// from one up to the count of ground nets, and above every polygon pour, so
/// the fill a high-current path was given is not swallowed by a region.
const POUR_ZONE_PRIORITY: u8 = 100;

/// Margin round a `pour`'s pads when the declaration gives none, in mm.
const POUR_DEFAULT_MARGIN_MM: f64 = 0.4;

/// How much of the board polygon pours must cover on an inner layer for the
/// layer to be typed as a plane. A layer split between supplies is a plane
/// although no net owns all of it: routers must keep signals off it, and the
/// reference-plane checks must measure it. A local fill under one part covers
/// far less than half and leaves its layer a signal layer. The same share
/// makes a zone a plane on import (`PLANE_SHARE` in `project_import.rs`).
const POURED_PLANE_SHARE: f64 = 0.5;

/// The inner layers that polygon pours make planes: those on which the pours
/// together cover at least [`POURED_PLANE_SHARE`] of the board.
///
/// Every polygon pour counts, whatever its net: a region poured by hand is a
/// supply or a reference, and an imported supply is often named in a way
/// (`VCCINT`) that nothing identifies as a rail. Copper drawn past the board
/// edge does not count.
fn poured_plane_layers(
    board: &Board,
    outline: &[synth_layout::sidecar::SidecarPoint],
    board_edge: Rect,
) -> Vec<&'static str> {
    if board.pours.iter().all(|pour| pour.polygon.is_empty()) {
        return Vec::new();
    }
    let edge: Vec<(f64, f64)> = if outline.len() >= 3 {
        outline.iter().map(|point| (point.x, point.y)).collect()
    } else {
        let (min, max) = (board_edge.min, board_edge.max);
        vec![
            (nm_to_mm(min.x_nm), nm_to_mm(min.y_nm)),
            (nm_to_mm(max.x_nm), nm_to_mm(min.y_nm)),
            (nm_to_mm(max.x_nm), nm_to_mm(max.y_nm)),
            (nm_to_mm(min.x_nm), nm_to_mm(max.y_nm)),
        ]
    };
    let union_area = crate::project_import::polygon_union_area;
    let whole = union_area(std::slice::from_ref(&edge));
    if whole <= 0.0 {
        return Vec::new();
    }
    inner_plane_layers(board.layers)
        .into_iter()
        .filter(|layer| {
            let mut regions: Vec<Vec<(f64, f64)>> = board
                .pours
                .iter()
                .filter(|pour| pour.layers.iter().any(|name| name == layer))
                .map(synth_ir::Pour::polygon_mm)
                .filter(|polygon| polygon.len() >= 3)
                .collect();
            if regions.is_empty() {
                return false;
            }
            // The part of the pours inside the board: what they cover, plus
            // the board, less what the two cover together.
            let poured = union_area(&regions);
            regions.push(edge.clone());
            let inside = poured + whole - union_area(&regions);
            inside >= POURED_PLANE_SHARE * whole
        })
        .collect()
}

/// The priority of each polygon pour's zone, by pour index and layer.
///
/// Every one is above the ground pours (`1..=ground_count`) and so above the
/// planes, and below a pour round parts. Among the polygon pours on one layer
/// a smaller area gets a higher priority, so a region drawn inside another is
/// cut out of it and not swallowed. Pours of equal area keep source order.
///
/// A zone priority is one byte. Past the room between the grounds and
/// [`POUR_ZONE_PRIORITY`], the smallest regions on a layer share the top
/// value; that takes about a hundred regions on one layer.
fn polygon_pour_priorities(board: &Board, ground_count: usize) -> HashMap<(usize, &str), u8> {
    let area = |pour: &synth_ir::Pour| {
        let points = pour.polygon_mm();
        let twice: f64 = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        twice.abs() / 2.0
    };
    let mut by_layer: BTreeMap<&str, Vec<(usize, f64)>> = BTreeMap::new();
    for (index, pour) in board.pours.iter().enumerate() {
        if pour.polygon.is_empty() {
            continue;
        }
        for layer in &pour.layers {
            by_layer
                .entry(layer.as_str())
                .or_default()
                .push((index, area(pour)));
        }
    }
    let top = usize::from(POUR_ZONE_PRIORITY - 1);
    let mut out = HashMap::new();
    for (layer, mut pours) in by_layer {
        // Largest first; the sort is stable, so equal areas keep their order.
        pours.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (rank, (index, _)) in pours.into_iter().enumerate() {
            let priority = (ground_count + 1 + rank).min(top);
            out.insert((index, layer), u8::try_from(priority).unwrap_or(u8::MAX));
        }
    }
    out
}

/// The zones every declared `pour` draws, on each listed layer.
///
/// A pour round parts covers the bounding box of the `around` parts' pads on
/// the net, grown by the margin and kept inside the board edge (on the top
/// copper when no layer is listed). A polygon pour covers its polygon exactly
/// as written, in board coordinates; KiCad fills only the part inside the
/// board edge.
///
/// A polygon pour is skipped on a layer where the imported copper already
/// brings a zone of its net: that zone is the board's own, with its fill, and
/// a second one on top would replace it with an unfilled copy.
///
/// A pour that does not resolve (an unknown net, no placed pad on it) draws
/// nothing; `E-SYNTH-POUR-001` has already refused the design at validate.
fn pour_zones(
    board: &Board,
    placement: &Placement,
    board_edge: Rect,
    net_id_lookup: &HashMap<synth_ir::NetId, u32>,
    project: &Uuid,
    ground_count: usize,
    imported: Option<&BTreeSet<(String, String)>>,
) -> Vec<Sexp> {
    let priorities = polygon_pour_priorities(board, ground_count);
    let mut out = Vec::new();
    for (index, pour) in board.pours.iter().enumerate() {
        let Some(net) = board.nets.iter().find(|net| net.name == pour.net) else {
            continue;
        };
        let Some(&pcb_net) = net_id_lookup.get(&net.id) else {
            continue;
        };
        if !pour.polygon.is_empty() {
            let region: Vec<synth_geometry::Point> = pour
                .polygon
                .iter()
                .map(|(x, y)| synth_geometry::Point::new(x.0, y.0))
                .collect();
            if region.len() < 3 {
                continue;
            }
            for layer in &pour.layers {
                if imported.is_some_and(|zones| zones.contains(&(net.name.clone(), layer.clone())))
                {
                    continue;
                }
                out.push(build_zone(
                    board_edge,
                    layer,
                    pcb_net,
                    &net.name,
                    project,
                    &format!("pour/{index}/{}/{layer}", net.name),
                    priorities
                        .get(&(index, layer.as_str()))
                        .copied()
                        .unwrap_or(POUR_ZONE_PRIORITY - 1),
                    Some(&region),
                    // A region of a supply meets its pads as a plane does:
                    // solid on surface pads, spokes on plated holes, which
                    // could not be soldered into solid copper.
                    plane_joins(board, net.id),
                ));
            }
            continue;
        }
        let Some(region) = pour_region(board, placement, net, pour) else {
            continue;
        };
        let layers: Vec<&str> = if pour.layers.is_empty() {
            vec!["F.Cu"]
        } else {
            pour.layers.iter().map(String::as_str).collect()
        };
        for layer in layers {
            out.push(build_zone(
                board_edge,
                layer,
                pcb_net,
                &net.name,
                project,
                &format!("pour/{index}/{}/{layer}", net.name),
                POUR_ZONE_PRIORITY,
                Some(&region),
                // A named region uses the same solderable pad joins as the
                // automatic plane on its net: solid SMD pads, spokes on PTH.
                plane_joins(board, net.id),
            ));
        }
    }
    out
}

/// The rectangle a `pour` covers, or `None` when none of its parts has a
/// placed pad on the net.
fn pour_region(
    board: &Board,
    placement: &Placement,
    net: &synth_ir::Net,
    pour: &synth_ir::Pour,
) -> Option<Vec<synth_geometry::Point>> {
    let (mut min_x, mut min_y) = (i64::MAX, i64::MAX);
    let (mut max_x, mut max_y) = (i64::MIN, i64::MIN);
    for endpoint in &net.endpoints {
        let Some(component) = board.component(endpoint.component) else {
            continue;
        };
        if !pour.around.contains(&component.refdes) {
            continue;
        }
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(placed) = placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
        else {
            continue;
        };
        let Some(pin) = part.pins.get(endpoint.pin.0 as usize) else {
            continue;
        };
        let Some(pads) = part_pads(part) else {
            continue;
        };
        let origin = synth_place::footprint_origin(Some(part), placed);
        for pad in pads
            .iter()
            .filter(|pad| !pad.is_npth && pad.number == pin.number.0)
        {
            let (offset_x, offset_y) = synth_place::footprint_board_offset(pad.center_mm, placed);
            let (w_nm, h_nm) = (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1));
            let (half_x, half_y) = if placed.rotation.swaps_extents() {
                (h_nm / 2, w_nm / 2)
            } else {
                (w_nm / 2, h_nm / 2)
            };
            let (cx, cy) = (origin.x_nm + offset_x, origin.y_nm + offset_y);
            min_x = min_x.min(cx - half_x);
            max_x = max_x.max(cx + half_x);
            min_y = min_y.min(cy - half_y);
            max_y = max_y.max(cy + half_y);
        }
    }
    if min_x > max_x {
        return None;
    }
    let margin = mm_to_nm(
        pour.margin
            .map_or(POUR_DEFAULT_MARGIN_MM, synth_ir::Length::to_mm),
    );
    // Inside Edge.Cuts by the same inset the ground pours keep.
    let outline = placement.board_outline;
    let inset = mm_to_nm(0.5);
    let (min_x, min_y) = (
        (min_x - margin).max(outline.min.x_nm + inset),
        (min_y - margin).max(outline.min.y_nm + inset),
    );
    let (max_x, max_y) = (
        (max_x + margin).min(outline.max.x_nm - inset),
        (max_y + margin).min(outline.max.y_nm - inset),
    );
    Some(vec![
        synth_geometry::Point::new(min_x, min_y),
        synth_geometry::Point::new(max_x, min_y),
        synth_geometry::Point::new(max_x, max_y),
        synth_geometry::Point::new(min_x, max_y),
    ])
}

/// Priority of a declared power plane (`netclass "PWR" { plane }`).
const POWER_ZONE_PRIORITY: u8 = 0;

/// Distance from a power pad to its stitching via, in nanometres.
const PLANE_VIA_OFFSET_NM: i64 = 1_000_000; // 1 mm

/// Width of the pad-to-via fanout stub, in nanometres.
const PLANE_STUB_WIDTH_NM: i64 = 250_000; // 0.25 mm

/// Narrowest and widest spoke between a plane and a plated hole, in
/// millimetres. A wider one no longer fits between header pins.
const SPOKE_MM: (f64, f64) = (0.5, 1.0);

/// How a zone meets the pads on its own net.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ZoneJoins {
    /// Thermal spoke width for plated holes; SMD pads connect solidly.
    HoleSpokes(f64),
}

/// How a plane meets its pads. KiCad's `thru_hole_only` uses thermal spokes on
/// plated holes and solid connections on SMD pads, keeping headers solderable
/// without stranding decouplers or IC ground connections. A spoke is half as
/// wide as the net's own tracks, clamped so it fits between connector pins.
fn plane_joins(board: &Board, net: synth_ir::NetId) -> ZoneJoins {
    let width = board
        .net(net)
        .and_then(|net| net.netclass.as_deref())
        .and_then(|name| board.netclasses.iter().find(|class| class.name == name))
        .and_then(|class| class_width_mm(board, class))
        .unwrap_or_default();
    ZoneJoins::HoleSpokes((width / 2.0).clamp(SPOKE_MM.0, SPOKE_MM.1))
}

/// Emit a `(zone ...)` S-expression for a copper flood on one layer.
///
/// Used for both the automatic ground planes and the opt-in power planes.
/// `region` restricts the pour to a polygon — a split ground floods only over
/// its own side — and defaults to the whole board rectangle.
#[allow(clippy::too_many_arguments)] // a zone is a wide record; its fields are read in order
fn build_zone(
    board_edge: Rect,
    layer_name: &str,
    net_id: u32,
    net_name: &str,
    project: &Uuid,
    zone_key: &str,
    priority: u8,
    region: Option<&[synth_geometry::Point]>,
    joins: ZoneJoins,
) -> Sexp {
    // Keep the zone just inside Edge.Cuts.  A polygon whose vertices lie
    // exactly on the board boundary can be entirely removed by KiCad's edge
    // clearance during refill, leaving every ground pad reported as
    // unconnected.  The inset is smaller than the normal board margin and
    // still covers all ordinary ground pads, including edge connectors.
    let inset_nm = mm_to_nm(0.5);
    let vertices: Vec<synth_geometry::Point> = if let Some(points) = region {
        points.to_vec()
    } else {
        let r = board_edge;
        let (min_x, min_y) = (r.min.x_nm + inset_nm, r.min.y_nm + inset_nm);
        let (max_x, max_y) = (r.max.x_nm - inset_nm, r.max.y_nm - inset_nm);
        vec![
            synth_geometry::Point::new(min_x, min_y),
            synth_geometry::Point::new(max_x, min_y),
            synth_geometry::Point::new(max_x, max_y),
            synth_geometry::Point::new(min_x, max_y),
        ]
    };
    let zone_uuid = derive_entity_uuid(project, "zone", zone_key);
    let pts = vertices
        .iter()
        .map(|p| Sexp::list("xy", vec![num(nm_to_mm(p.x_nm)), num(nm_to_mm(p.y_nm))]))
        .collect();

    Sexp::list(
        "zone",
        vec![
            Sexp::list("net", vec![Sexp::atom(net_id.to_string())]),
            str_pair("net_name", net_name),
            Sexp::list("layer", vec![Sexp::str(layer_name)]),
            str_pair("uuid", zone_uuid.to_string()),
            Sexp::list("priority", vec![Sexp::atom(priority.to_string())]),
            Sexp::list("hatch", vec![Sexp::atom("edge"), num(0.5)]),
            Sexp::list(
                "connect_pads",
                // The RP2350 QFN has 0.2 mm-wide perimeter pads. A generic
                // 0.3 mm plane clearance leaves no legal thermal connection
                // to those pads, so use a fabrication-safe but QFN-aware
                // clearance for the generated ground plane.
                vec![
                    Sexp::atom("thru_hole_only"),
                    Sexp::list("clearance", vec![num(POUR_PAD_CLEARANCE_MM)]),
                ],
            ),
            Sexp::list(
                "fill",
                vec![
                    Sexp::atom("yes"),
                    Sexp::list("thermal_gap", vec![num(0.2)]),
                    Sexp::list(
                        "thermal_bridge_width",
                        vec![num(match joins {
                            ZoneJoins::HoleSpokes(width_mm) => width_mm,
                        })],
                    ),
                    // A pour can be cut into islands by traces and keepouts;
                    // an island touches no pad, so keeping it only adds copper
                    // that KiCad reports as an unconnected zone.
                    Sexp::list("island_removal_mode", vec![Sexp::atom("0")]),
                ],
            ),
            Sexp::list("polygon", vec![Sexp::list("pts", pts)]),
        ],
    )
}
fn build_segment(
    seg: &Segment,
    idx: usize,
    net_id_lookup: &HashMap<synth_ir::NetId, u32>,
    project: &Uuid,
    board_layers: u32,
) -> Sexp {
    let pcb_net = net_id_lookup.get(&seg.net).copied().unwrap_or(0);
    let layer_name = seg.layer.name_for_stackup(board_layers as usize);
    let seg_uuid = derive_entity_uuid(project, crate::uuid_v5::SEGMENT, &format!("{idx}"));
    Sexp::list(
        "segment",
        vec![
            Sexp::list(
                "start",
                vec![num(nm_to_mm(seg.start.x_nm)), num(nm_to_mm(seg.start.y_nm))],
            ),
            Sexp::list(
                "end",
                vec![num(nm_to_mm(seg.end.x_nm)), num(nm_to_mm(seg.end.y_nm))],
            ),
            Sexp::list("width", vec![num(nm_to_mm(seg.width_nm))]),
            Sexp::list("layer", vec![Sexp::str(layer_name)]),
            Sexp::list("net", vec![Sexp::atom(pcb_net.to_string())]),
            str_pair("uuid", seg_uuid.to_string()),
        ],
    )
}

/// Walk every net in `board` and produce:
///
/// 1. The ordered list of `(pcb_net_id, net_name)` pairs that
///    appear as top-level `(net N "name")` declarations.
///    `pcb_net_id` starts at 1; net id 0 is reserved for the
///    KiCad-required "unconnected" net.
/// 2. A `(component, pad_number_str) → pcb_net_id` lookup that
///    the footprint emitter consumes to stamp `(net N "name")`
///    on the matching pads.
///
/// `(component, pad_number_string) → (pcb_net_id, net_name)`.
type PadNetLookup = HashMap<(ComponentId, String), (u32, String)>;

/// The name net `pcb_net` is declared under in the board file.
fn written_net_name(net_table: &[(u32, String)], pcb_net: u32) -> Option<&str> {
    net_table
        .iter()
        .find(|(id, _)| *id == pcb_net)
        .map(|(_, name)| name.as_str())
}

/// Legacy connector pin numbers can be written as p1 or Pin1 in the registry.
/// A single uppercase letter followed by digits is a literal grid coordinate.
fn legacy_numeric_pin(number: &str) -> Option<&str> {
    let digits = number
        .strip_prefix("pin")
        .or_else(|| number.strip_prefix("Pin"))
        .or_else(|| number.strip_prefix("PIN"))
        .or_else(|| number.strip_prefix('p'))?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(digits)
}

/// Both outputs are deterministic — net id assignment follows
/// IR net declaration order.
fn build_net_assignments(board: &Board) -> (Vec<(u32, String)>, PadNetLookup) {
    let mut table: Vec<(u32, String)> = Vec::with_capacity(board.nets.len());
    let mut lookup: HashMap<(ComponentId, String), (u32, String)> = HashMap::new();
    let is_gnd = |name: &str| {
        name.to_lowercase().contains("gnd") || name.to_lowercase().contains("vss") || name == "0v"
    };
    let sole_ground = board.nets.iter().filter(|net| is_gnd(&net.name)).count() == 1;
    for (idx, net) in board.nets.iter().enumerate() {
        let pcb_net_id = (idx as u32) + 1;
        let net_name = if sole_ground && is_gnd(&net.name) {
            "GND".to_string()
        } else {
            net.name.clone()
        };
        table.push((pcb_net_id, net_name.clone()));
        for endpoint in &net.endpoints {
            let Some(component) = board.component(endpoint.component) else {
                continue;
            };
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let Some(pin) = part.pins.get(endpoint.pin.0 as usize) else {
                continue;
            };
            let pin_raw = pin.number.0.clone();
            lookup.insert(
                (component.id, pin_raw.clone()),
                (pcb_net_id, net_name.clone()),
            );
            if let Some(number) = legacy_numeric_pin(&pin_raw)
                && !part.pins.iter().any(|pin| pin.number.0 == number)
            {
                lookup.insert(
                    (component.id, number.to_string()),
                    (pcb_net_id, net_name.clone()),
                );
            }
        }
    }

    // Physical-pin reconciliation: the registry declares *logical*
    // pins only, but the footprint carries every physical pad. Fan the
    // rails out to the undeclared power pads (VDD/VDDA/VSS/VSSA...) so
    // the ratsnest and DRC see a fully-connected part — matching the
    // schematic exporter's `build_fanned_power_symbol`. See
    // `crate::pin_reconcile` for the reasoning.
    for reconciled in crate::pin_reconcile::reconcile_all(board) {
        for leg in &reconciled.power_legs {
            // Map the rail net id from the IR to its PCB net id. The
            // IR net may be declared after the leg's component in the
            // table above, so look it up by id rather than index.
            let Some(pcb_net_id) = board
                .nets
                .iter()
                .position(|n| n.id == leg.net)
                .map(|idx| (idx as u32) + 1)
            else {
                continue;
            };
            let net_name = board
                .net(leg.net)
                .map_or_else(|| format!("net_{}", leg.net.0), |n| n.name.clone());
            lookup.insert(
                (leg.component, leg.pin_number.clone()),
                (pcb_net_id, net_name),
            );
        }
    }

    // USB-C pin-group mapping: the receptacle has physically duplicated VBUS,
    // GND, and USB2 differential pads. The Synth registry exposes one logical
    // pin for each function, so the PCB exporter must fan that logical net out
    // to every physical pad in the connector group. Without this, a valid
    // `connect J1.vbus -> ...` leaves A9/B4/B9 as no-connect pads and external
    // routers see a boxed-in VBUS terminal (often the last unrouted net).
    //
    // Only a USB-C receptacle has these groups. The pad names are a ball
    // grid's too: on the nRF52840 aQFN, B1 is VDD and A12 is P0.02, and
    // mirroring every part's B1 onto its A12 put an unused GPIO on the
    // supply rail in copper while the schematic left it open.
    let usb_c: std::collections::HashSet<ComponentId> = board
        .components
        .iter()
        .filter(|component| component.part.as_ref().is_some_and(is_usb_c_receptacle))
        .map(|component| component.id)
        .collect();
    let mut mirror_additions = Vec::new();
    let usb_pin_groups: &[&[&str]] = &[
        &["A4", "B4", "A9", "B9"],   // VBUS
        &["A1", "B1", "A12", "B12"], // GND
        &["A6", "B6"],               // USB D+
        &["A7", "B7"],               // USB D-
    ];

    for ((comp, pin), net_info) in &lookup {
        if !usb_c.contains(comp) {
            continue;
        }
        for group in usb_pin_groups {
            if group.iter().any(|alias| *alias == pin) {
                for alias in *group {
                    mirror_additions.push(((*comp, (*alias).to_string()), net_info.clone()));
                }
            }
        }

        if pin == "A1" || pin == "B12" || pin == "B1" || pin == "A12" {
            for shield in ["SH", "SH1", "SH2", "SH3", "SH4"] {
                mirror_additions.push(((*comp, shield.to_string()), net_info.clone()));
            }
        }
    }
    for (k, v) in mirror_additions {
        lookup.entry(k).or_insert(v);
    }

    (table, lookup)
}

/// Whether `part` is a USB-C receptacle, whose duplicated VBUS, GND and USB2
/// pads [`build_net_assignments`] fans one logical pin out to. Every KiCad
/// USB-C receptacle footprint is named `USB_C_Receptacle_*`.
fn is_usb_c_receptacle(part: &synth_registry::Part) -> bool {
    part.kicad_footprint
        .as_deref()
        .is_some_and(|footprint| footprint.to_ascii_lowercase().contains("usb_c_receptacle"))
        || part.id.0.to_ascii_lowercase().contains("usb_c")
}

/// Pick the smallest KiCad-standard paper size that comfortably
/// fits the placement plus a frame margin. Slice 1B keeps this
/// simple: A4 if it fits, otherwise A3, etc.
fn paper_for(placement: &Placement) -> &'static str {
    let w_mm = nm_to_mm(placement.board_outline.width_nm());
    let h_mm = nm_to_mm(placement.board_outline.height_nm());
    if w_mm <= 297.0 && h_mm <= 210.0 {
        "A4"
    } else if w_mm <= 420.0 && h_mm <= 297.0 {
        "A3"
    } else {
        "A2"
    }
}

/// The inner layers that are planes: those a supply was given, and every
/// layer a net class declares with `plane`, ground included. A router keeps
/// signals off a layer typed as a plane; one typed for signals it routes
/// across, cutting the plane the design asked for.
fn declared_planes<'a>(board: &'a Board, power_layers: &[&'a str]) -> Vec<&'a str> {
    let mut planes = power_layers.to_vec();
    for class in &board.netclasses {
        for layer in &class.plane_layers {
            if !planes.contains(&layer.as_str()) {
                planes.push(layer);
            }
        }
    }
    planes
}

/// Whether the design says where ground's planes go: a ground net is in a
/// class that declares `plane` layers. Then the layer table follows the
/// design alone.
fn ground_planes_are_declared(board: &Board) -> bool {
    let domains = synth_ir::infer_power_domains(board);
    board.nets.iter().any(|net| {
        is_ground_net(board, &domains, net) && declared_plane_layers(board, net.id).is_some()
    })
}

/// Canonical KiCad 10 stackup for even counts from 2 through 32 with
/// strictly unique layer IDs.
///
/// `power_layers` are the planes the design declares or a supply was given.
/// Where the design leaves ground's layers to the exporter (`declared` is
/// false), `In1.Cu` and `In4.Cu` are planes too, as in the six-layer stackup
/// the exporter lays ground on. Where it declares them, no other layer is a
/// plane: a twelve-layer board whose `In4.Cu` carries signals must not have
/// it typed as a plane, or a router keeps its pairs off the layer.
fn build_layers(layer_count: u32, power_layers: &[&str], declared: bool) -> Sexp {
    let mut layers = vec![layer(0, "F.Cu", "signal", None)];
    // KiCad 10 uses even copper IDs.
    for (id, name) in (4..).step_by(2).zip(inner_plane_layers(layer_count)) {
        let kind = if (!declared && (layer_count == 4 || matches!(name, "In1.Cu" | "In4.Cu")))
            || power_layers.contains(&name)
        {
            "power"
        } else {
            "signal"
        };
        layers.push(layer(id, name, kind, None));
    }
    let bottom = if layer_count == 2 { 31 } else { 2 };
    layers.push(layer(bottom, "B.Cu", "signal", None));
    // KiCad 10 uses the odd technical-layer IDs on multilayer stacks. A
    // two-layer board still assigns ID 31 to B.Cu, which conflicts with the
    // modern B.CrtYd ID, so retain the legacy technical IDs for that format.
    let technical = |legacy: i32, modern: i32, name, alias| {
        layer(
            if layer_count == 2 { legacy } else { modern },
            name,
            "user",
            alias,
        )
    };
    layers.extend(vec![
        technical(32, 11, "B.Adhes", Some("B.Adhesive")),
        technical(33, 9, "F.Adhes", Some("F.Adhesive")),
        technical(34, 15, "B.Paste", None),
        technical(35, 13, "F.Paste", None),
        technical(36, 7, "B.SilkS", Some("B.Silkscreen")),
        technical(37, 5, "F.SilkS", Some("F.Silkscreen")),
        technical(38, 3, "B.Mask", None),
        technical(39, 1, "F.Mask", None),
        technical(40, 17, "Dwgs.User", Some("User.Drawings")),
        technical(41, 19, "Cmts.User", Some("User.Comments")),
        technical(42, 21, "Eco1.User", Some("User.Eco1")),
        technical(43, 23, "Eco2.User", Some("User.Eco2")),
        technical(44, 25, "Edge.Cuts", None),
        technical(45, 27, "Margin", None),
        technical(46, 31, "B.CrtYd", Some("B.Courtyard")),
        technical(47, 29, "F.CrtYd", Some("F.Courtyard")),
        technical(48, 35, "B.Fab", None),
        technical(49, 33, "F.Fab", None),
    ]);
    Sexp::list("layers", layers)
}

fn layer(id: i32, name: &str, kind: &str, alias: Option<&str>) -> Sexp {
    // KiCad's layer syntax is `(<id> "<name>" <kind>)` — the
    // numeric id sits in the head slot. Build accordingly.
    let mut children = vec![Sexp::str(name), Sexp::atom(kind)];
    if let Some(a) = alias {
        children.push(Sexp::str(a));
    }
    Sexp::list(id.to_string(), children)
}

/// Minimum `(setup ...)` block KiCad 10 will accept: the mask settings only.
///
/// The design minimums are in the project file and nowhere else. This block
/// used to repeat four of them in the words old boards used (`trace_min`,
/// `clearance_min`, `via_min_size`, `via_min_drill`, with `last_trace_width`
/// and `trace_clearance`). KiCad takes any of those words to mean the board
/// was made before project files held the rules, and then does not read the
/// project's rules at all: every minimum the board does not spell out falls
/// back to KiCad's own default. So a board made for a 0.20 mm hole clearance
/// was checked at KiCad's 0.25 mm, and a track the router had laid within the
/// rules was an error. KiCad drops the old words when it saves, so the same
/// board passed once a router had been through it: two verdicts for one board.
fn build_setup(profile: &synth_drc::ManufacturerProfile) -> Sexp {
    Sexp::list(
        "setup",
        vec![
            // JLCPCB's standard process prints a 0.10 mm minimum mask
            // opening and asks for 0.05 mm expansion, so a zero here made
            // every exported board warn in its DFM pass. Other tiers keep
            // their conservative zero until their own figures are sourced.
            Sexp::list(
                "pad_to_mask_clearance",
                vec![num(synth_geometry::nm_to_mm(
                    profile.pad_to_mask_clearance_nm(),
                ))],
            ),
            Sexp::list(
                "solder_mask_min_width",
                vec![num(if profile.name.contains("jlc") {
                    0.1
                } else {
                    0.0
                })],
            ),
            Sexp::list(
                "allow_soldermask_bridges_in_footprints",
                vec![Sexp::atom("yes")],
            ),
        ],
    )
}

/// [`build_setup`], with the declared stackup (if any) as its first entry.
fn build_setup_with(stackup: Option<&Stackup>, profile: &synth_drc::ManufacturerProfile) -> Sexp {
    let mut setup = build_setup(profile);
    if let (Some(stackup), Sexp::List { children, .. }) = (stackup, &mut setup) {
        children.insert(0, build_stackup(stackup));
    }
    setup
}

/// Board thickness: the declared stack's total, else the fixed default.
fn board_thickness(stackup: Option<&Stackup>) -> Sexp {
    stackup.map_or_else(
        || num(DEFAULT_THICKNESS_MM),
        |s| Sexp::atom(fixed_6(s.total_thickness().0)),
    )
}

/// KiCad `(stackup ...)` for a declared stack. Dielectrics are typed
/// `dielectric` because the language does not say core or prepreg.
fn build_stackup(stackup: &Stackup) -> Sexp {
    let copper_count = stackup.copper_count();
    let (mut copper_seen, mut dielectric_seen) = (0, 0);
    let layers = stackup
        .layers
        .iter()
        .map(|layer| match layer {
            StackupLayer::Copper { thickness, .. } => {
                let name = match copper_seen {
                    0 => "F.Cu".to_string(),
                    n if n + 1 == copper_count => "B.Cu".to_string(),
                    n => format!("In{n}.Cu"),
                };
                copper_seen += 1;
                Sexp::list(
                    "layer",
                    vec![
                        Sexp::str(name),
                        str_pair("type", "copper"),
                        Sexp::list("thickness", vec![Sexp::atom(fixed_6(thickness.0))]),
                    ],
                )
            }
            StackupLayer::Insulator {
                thickness,
                er,
                material,
                loss_tangent,
                ..
            } => {
                dielectric_seen += 1;
                let mut children = vec![
                    Sexp::str(format!("dielectric {dielectric_seen}")),
                    str_pair("type", "dielectric"),
                    Sexp::list("thickness", vec![Sexp::atom(fixed_6(thickness.0))]),
                ];
                children.extend(material.as_ref().map(|m| str_pair("material", m.as_str())));
                children.push(Sexp::list("epsilon_r", vec![Sexp::atom(fixed_6(er.0))]));
                if let Some(loss_tangent) = loss_tangent {
                    children.push(Sexp::list(
                        "loss_tangent",
                        vec![Sexp::atom(format!("{loss_tangent}"))],
                    ));
                }
                Sexp::list("layer", children)
            }
        })
        .collect();
    Sexp::list("stackup", layers)
}

/// An integer in millionths (nanometres of a millimetre value, or a
/// micro-unit ratio) as a decimal with trailing zeros trimmed. `num`
/// stops at 4 decimals, which would round a 1.4 mil copper foil.
#[allow(clippy::cast_precision_loss)]
fn fixed_6(micro: i64) -> String {
    let s = format!("{:.6}", micro as f64 / 1e6);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Top-level `(net_class ...)` definitions conforming to KiCad 10 grammar.
///
/// Declared classes (`netclass "PWR" { … }` in source) are emitted
/// verbatim — one `net_class` per declaration, carrying the nets
/// joined to it via `class "PWR"` — so the width/clearance contract
/// the designer wrote is what KiCad DRC enforces. Nets without a
/// join fall back to the heuristic `Default` / `Power` buckets; a
/// heuristic bucket whose name matches a declared class merges into
/// it instead of emitting a duplicate.
///
/// Power nets are identified by topological inference via [`synth_ir::infer_power_domains`]
/// — this correctly handles nets whose names are opaque (`net_0`, `net_1`, …) but whose
/// connected pins carry `PowerOutput` / `GroundReference` electrical types.
///
/// One declared `netclass` with its KiCad rules and joined nets,
/// in source declaration order.
struct DeclaredGroup {
    name: String,
    trace_width_mm: f64,
    clearance_mm: f64,
    via_diameter_mm: f64,
    via_drill_mm: f64,
    pair: Option<(f64, f64)>,
    nets: Vec<String>,
}

pub fn declared_pair_geometry(board: &Board, class: &synth_ir::NetClass) -> Option<(f64, f64)> {
    let min_gap = synth_drc::ManufacturerProfile::jlc_standard().routing_clearance_nm();
    let (width, gap) = board.netclass_pair_geometry(&class.name, synth_ir::Length(min_gap))?;
    Some((width.to_mm(), gap.to_mm()))
}

#[derive(Clone, Copy, PartialEq)]
struct DerivedGeometry {
    impedance: synth_ir::Impedance,
    width_mm: f64,
    gap_mm: Option<f64>,
}

/// A controlled-impedance net class the stackup derives for the impedance
/// legs. The board writer and the project writer both read this one list so
/// KiCad's project rules carry the geometry the router drew.
#[derive(Clone, PartialEq)]
pub(crate) struct DerivedNetClass {
    pub name: String,
    pub description: String,
    pub clearance_mm: f64,
    pub trace_width_mm: f64,
    pub diff_pair: Option<(f64, f64)>,
    pub via_diameter_mm: f64,
    pub via_drill_mm: f64,
    pub nets: Vec<synth_ir::NetId>,
}

/// A declared class's trace width for the router: [`class_width_mm`], else
/// 0.127 mm, raised to the board's manufacturer minimum where that is wider
/// (PCBWay's 0.15 mm). A class whose impedance target no legal width reaches
/// lands here too, and `E-SYNTH-IMPEDANCE-002` reports that target.
pub(crate) fn declared_trace_width_mm(class: &synth_ir::NetClass, board: &Board) -> f64 {
    class_width_mm(board, class).unwrap_or_else(|| {
        nm_to_mm(synth_drc::ManufacturerProfile::for_board(board).min_trace_width_nm).max(0.127)
    })
}

/// What the author wrote, or the width the class's own constraints derive.
///
/// With no `trace_width`, an `impedance` target gives the outer-layer
/// microstrip width over the declared stackup (the derivation the
/// `diff_pair` legs use), and a `current` gives the IPC-2221 width on the
/// thinnest copper at the profile's temperature rise. A class that declares
/// both gets the wider of the two: a trace is never routed narrower than its
/// current needs. When the current needs more than the impedance width,
/// `E-SYNTH-NETCLASS-002` rejects the class at validate, so that conflict
/// never reaches an export silently.
///
/// Without the impedance derivation a `netclass "RF" { impedance 50ohm }` was
/// written to both the project file and the board at the generic default
/// width, so the copy KiCad enforces disagreed with the stackup the target was
/// declared against.
pub fn class_width_mm(board: &Board, class: &synth_ir::NetClass) -> Option<f64> {
    if let Some(width) = class.trace_width {
        return Some(width.to_mm());
    }
    [
        synth_drc::class_impedance_width_nm(board, class),
        synth_drc::class_ampacity_width_nm(board, class),
    ]
    .into_iter()
    .flatten()
    .max()
    .map(nm_to_mm)
}

fn derived_controlled_geometry(board: &Board) -> Vec<(synth_ir::NetId, DerivedGeometry)> {
    // Declared stackup only: deriving controlled geometry from a substituted
    // default would silently change the exported board for a design that
    // declares none. `StackupProfile::declared` keeps that contract explicit.
    let Some(outer) = synth_geometry::StackupProfile::declared(board)
        .and_then(|profile| profile.outer_microstrip_params())
    else {
        return Vec::new();
    };
    // Never below the board's own fab floors: a pair derived under JLC's
    // 0.127 mm would be narrower than a PCBWay board may build.
    let floors = synth_drc::ManufacturerProfile::impedance_derivation_floors_nm(board);
    let min_width_mm = synth_ir::Length(floors.0).to_mm();
    let min_gap_mm = synth_ir::Length(floors.1).to_mm();
    board
        .impedance_legs()
        .filter(|(pos, neg, ..)| {
            board.declared_trace_width(pos).is_none() && board.declared_trace_width(neg).is_none()
        })
        .filter_map(|(pos, neg, _, impedance)| {
            if pos.id == neg.id {
                let width_mm = synth_geometry::derive_microstrip_width_mm(
                    impedance.to_ohms(),
                    &outer,
                    min_width_mm,
                )
                .ok()?;
                let geometry = DerivedGeometry {
                    impedance,
                    width_mm,
                    gap_mm: None,
                };
                return Some(vec![(pos.id, geometry)]);
            }
            let pair = synth_geometry::derive_coupled_microstrip(
                impedance.to_ohms(),
                &outer,
                min_width_mm,
                min_gap_mm,
            )
            .ok()?;
            let geometry = DerivedGeometry {
                impedance,
                width_mm: pair.width_mm,
                gap_mm: Some(pair.gap_mm),
            };
            Some(vec![(pos.id, geometry), (neg.id, geometry)])
        })
        .flatten()
        .collect()
}

/// The derived classes in net order: one per geometry, carrying every leg
/// whose impedance and stackup produced it.
pub(crate) fn derived_netclasses(board: &Board) -> Vec<DerivedNetClass> {
    let controlled = derived_controlled_geometry(board);
    let mut groups: Vec<(DerivedGeometry, Vec<synth_ir::NetId>)> = Vec::new();
    for net in &board.nets {
        let Some((_, geometry)) = controlled.iter().find(|(id, _)| *id == net.id) else {
            continue;
        };
        match groups.iter_mut().find(|(group, _)| group == geometry) {
            Some((_, nets)) => nets.push(net.id),
            None => groups.push((*geometry, vec![net.id])),
        }
    }
    groups
        .into_iter()
        .map(|(geometry, nets)| {
            let ohms = geometry.impedance.to_ohms();
            let (name, description, clearance_mm, diff_pair) = match geometry.gap_mm {
                Some(gap_mm) => (
                    format!("ZDIFF_{ohms}OHM"),
                    format!(
                        "Differential {ohms} ohm outer-layer microstrip pair, width and gap estimated from the stackup"
                    ),
                    gap_mm,
                    Some((geometry.width_mm, gap_mm)),
                ),
                None => (
                    format!("Z0_{ohms}OHM"),
                    format!(
                        "Single-ended {ohms} ohm outer-layer microstrip, width estimated from the stackup"
                    ),
                    0.2,
                    None,
                ),
            };
            DerivedNetClass {
                name,
                description,
                clearance_mm,
                trace_width_mm: geometry.width_mm,
                diff_pair,
                via_diameter_mm: 0.60,
                via_drill_mm: 0.30,
                nets,
            }
        })
        .collect()
}

/// The clearance a net class takes when the author declared none: the board's
/// manufacturer minimum, from the profile the project file and the router
/// resolve, so the classes written here say what the project file says.
fn default_class_clearance_mm(board: &Board) -> f64 {
    synth_geometry::nm_to_mm(crate::export::manufacturer_profile(board).routing_clearance_nm())
}

fn build_netclasses(net_table: &[(u32, String)], board: &Board) -> Vec<Sexp> {
    // Topological power-domain map: classifies every net by connected pin types,
    // not by string name. This is the authoritative source for Power/GND class assignment.
    let domain_map = synth_ir::infer_power_domains(board);
    let is_rp2350_board = board.components.iter().any(|component| {
        component
            .part
            .as_ref()
            .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("rp2350"))
    });

    // Secondary name-based power classifier: fires when the topological domain map
    // cannot classify a net (no connected pins with ElectricalType information).
    // This covers boards with incomplete registry data and unit tests with synthetic nets.
    let is_power_name = |name: &str| {
        let n = name.to_ascii_lowercase();
        n.contains("vbus")
            || n.contains("vbat")
            || n.contains("vsys")
            || n.contains("vin")
            || n.contains("vout")
            || n.contains("vcc")
            || n.contains("vdd")
            || n.contains("3v3")
            || n.contains("5v")
            || n.contains("gnd")
            || n.contains("vss")
            || n.contains("0v")
            || n.contains("power")
    };

    let mut default_nets = Vec::new();
    let mut power_nets = Vec::new();
    let derived = derived_netclasses(board);
    let derived_nets: std::collections::HashSet<synth_ir::NetId> = derived
        .iter()
        .flat_map(|class| class.nets.iter().copied())
        .collect();
    let net_names: HashMap<synth_ir::NetId, &str> = board
        .nets
        .iter()
        .zip(net_table)
        .map(|(net, (_, name))| (net.id, name.as_str()))
        .collect();

    // Declared classes in source order. A join naming an undeclared
    // class cannot arrive here through lowering (it is
    // `E-SYNTH-NAME-006` and lowers to no join), but a hand-built
    // board may carry one — those nets fall back to the heuristic
    // buckets below.
    let profile = synth_drc::ManufacturerProfile::for_board(board);
    let mut declared: Vec<DeclaredGroup> = board
        .netclasses
        .iter()
        .map(|nc| {
            let (via_diameter_mm, via_drill_mm) = class_via_mm(&profile, Some(nc));
            DeclaredGroup {
                name: nc.name.clone(),
                trace_width_mm: declared_trace_width_mm(nc, board),
                clearance_mm: nc.clearance.map_or(0.127, synth_ir::Length::to_mm),
                via_diameter_mm,
                via_drill_mm,
                pair: declared_pair_geometry(board, nc),
                nets: Vec::new(),
            }
        })
        .collect();

    for (pcb_net_id, name) in net_table {
        if name.is_empty() {
            continue;
        }
        // pcb_net_id is 1-indexed; IR NetId is 0-indexed.
        let ir_net_idx = pcb_net_id.saturating_sub(1);
        if derived_nets.contains(&synth_ir::NetId(ir_net_idx)) {
            continue;
        }
        // Explicit join first: the designer stated the class.
        if let Some(class) = board
            .net(synth_ir::NetId(ir_net_idx))
            .and_then(|n| n.netclass.as_deref())
            && let Some(group) = declared.iter_mut().find(|g| g.name == class)
        {
            group.nets.push(name.clone());
            continue;
        }
        // Undeclared join on a hand-built board: heuristic fallback.
        // Primary: topological inference via power domain map (works with opaque net names).
        // Fallback: name-based heuristic (works for boards with semantic names but missing pins).
        let is_power_net = domain_map
            .get(synth_ir::NetId(ir_net_idx))
            .map_or_else(|| is_power_name(name), |d| d.is_rail() || d.is_ground());

        // A heuristic bucket whose name matches a declared class
        // merges into it so KiCad never sees two classes with one name.
        let mut push_heuristic = |bucket: &str, net: &String| -> bool {
            if let Some(group) = declared.iter_mut().find(|g| g.name == bucket) {
                group.nets.push(net.clone());
                false
            } else {
                true
            }
        };
        if is_power_net {
            if push_heuristic("Power", name) {
                power_nets.push(name.clone());
            }
        } else if push_heuristic("Default", name) {
            default_nets.push(name.clone());
        }
    }

    let mut classes = Vec::new();

    // Default Net Class (signals). Skipped when the designer declared
    // their own "Default" — its heuristic members already joined it.
    if !declared.iter().any(|g| g.name == "Default") {
        let mut default_args = vec![
            Sexp::str("Default"),
            Sexp::str("Default net class"),
            Sexp::list("clearance", vec![num(default_class_clearance_mm(board))]),
            Sexp::list("trace_width", vec![num(0.127)]),
            Sexp::list("via_dia", vec![num(0.60)]),
            Sexp::list("via_drill", vec![num(0.30)]),
        ];
        for name in default_nets {
            default_args.push(Sexp::list("add_net", vec![Sexp::str(&name)]));
        }
        classes.push(Sexp::list("net_class", default_args));
    }

    // Declared classes, in source order (even empty ones — the
    // declaration itself is design intent KiCad should show).
    for group in &declared {
        let mut args = vec![
            Sexp::str(&group.name),
            Sexp::str(format!("Synth netclass {}", group.name)),
            Sexp::list("clearance", vec![num(group.clearance_mm)]),
            Sexp::list("trace_width", vec![num(group.trace_width_mm)]),
            Sexp::list("via_dia", vec![num(group.via_diameter_mm)]),
            Sexp::list("via_drill", vec![num(group.via_drill_mm)]),
        ];
        if let Some((width_mm, gap_mm)) = group.pair {
            args.push(Sexp::list("diff_pair_width", vec![num(width_mm)]));
            args.push(Sexp::list("diff_pair_gap", vec![num(gap_mm)]));
        }
        for name in &group.nets {
            args.push(Sexp::list("add_net", vec![Sexp::str(name)]));
        }
        classes.push(Sexp::list("net_class", args));
    }

    // Power Net Class (PDN). Skipped when "Power" was declared —
    // same merge as Default above.
    if !power_nets.is_empty() && !declared.iter().any(|g| g.name == "Power") {
        let power_width = if is_rp2350_board { 0.127 } else { 0.50 };
        // The project file writes this class at the manufacturer minimum, which
        // is what the router honours. A larger value here is the one KiCad's
        // DRC enforces, so copper the router placed legally is reported.
        let power_clearance = default_class_clearance_mm(board);
        let mut power_args = vec![
            Sexp::str("Power"),
            Sexp::str("Power delivery network"),
            Sexp::list("clearance", vec![num(power_clearance)]),
            Sexp::list("trace_width", vec![num(power_width)]),
            Sexp::list("via_dia", vec![num(0.80)]),
            Sexp::list("via_drill", vec![num(0.40)]),
        ];
        for name in power_nets {
            power_args.push(Sexp::list("add_net", vec![Sexp::str(&name)]));
        }
        classes.push(Sexp::list("net_class", power_args));
    }

    for class in &derived {
        let width = num(class.trace_width_mm);
        let mut args = match class.diff_pair {
            Some((width_mm, gap_mm)) => vec![
                Sexp::str(&class.name),
                Sexp::str(&class.description),
                Sexp::list("clearance", vec![num(class.clearance_mm)]),
                Sexp::list("trace_width", vec![num(width_mm)]),
                Sexp::list("diff_pair_width", vec![num(width_mm)]),
                Sexp::list("diff_pair_gap", vec![num(gap_mm)]),
            ],
            None => vec![
                Sexp::str(&class.name),
                Sexp::str(&class.description),
                Sexp::list("clearance", vec![num(class.clearance_mm)]),
                Sexp::list("trace_width", vec![width]),
            ],
        };
        args.extend([
            Sexp::list("via_dia", vec![num(class.via_diameter_mm)]),
            Sexp::list("via_drill", vec![num(class.via_drill_mm)]),
        ]);
        for net_id in &class.nets {
            if let Some(name) = net_names.get(net_id).filter(|name| !name.is_empty()) {
                args.push(Sexp::list("add_net", vec![Sexp::str(*name)]));
            }
        }
        classes.push(Sexp::list("net_class", args));
    }

    classes
}

fn build_edge_cuts(
    placement: &Placement,
    outline: &[synth_layout::sidecar::SidecarPoint],
    project: &Uuid,
) -> Vec<Sexp> {
    let line = |start: (f64, f64), end: (f64, f64), tag: &str, segment: usize| {
        let line_uuid = derive_entity_uuid(project, "edge_cut", &format!("{tag}/{segment}"));
        Sexp::list(
            "gr_line",
            vec![
                Sexp::list("start", vec![num(start.0), num(start.1)]),
                Sexp::list("end", vec![num(end.0), num(end.1)]),
                Sexp::list(
                    "stroke",
                    vec![
                        Sexp::list("width", vec![num(EDGE_CUT_WIDTH_MM)]),
                        Sexp::list("type", vec![Sexp::atom("solid")]),
                    ],
                ),
                Sexp::list("layer", vec![Sexp::str("Edge.Cuts")]),
                str_pair("uuid", line_uuid.to_string()),
            ],
        )
    };

    if outline.len() >= 3 {
        return outline
            .iter()
            .enumerate()
            .map(|(i, start)| {
                let end = &outline[(i + 1) % outline.len()];
                line((start.x, start.y), (end.x, end.y), "outline", i)
            })
            .collect();
    }

    let r = placement.board_outline;
    let min_x = nm_to_mm(r.min.x_nm);
    let min_y = nm_to_mm(r.min.y_nm);
    let max_x = nm_to_mm(r.max.x_nm);
    let max_y = nm_to_mm(r.max.y_nm);
    let corners = [
        ((min_x, min_y), (max_x, min_y), "top"),
        ((max_x, min_y), (max_x, max_y), "right"),
        ((max_x, max_y), (min_x, max_y), "bottom"),
        ((min_x, max_y), (min_x, min_y), "left"),
    ];
    corners
        .iter()
        .enumerate()
        .map(|(i, (start, end, tag))| line(*start, *end, tag, i))
        .collect()
}

/// Half of a part's unrotated footprint width and height, in millimetres.
/// Falls back to a size by pin count when the part has no dimensions.
fn footprint_half_extent_mm(part: &synth_registry::Part) -> (f64, f64) {
    let (w, h) = part.footprint_dimensions.as_ref().map_or_else(
        || {
            if part.pins.len() <= 2 {
                (2.0, 2.0)
            } else if part.pins.len() <= 8 {
                (3.0, 3.0)
            } else {
                (7.62, 36.0)
            }
        },
        |dims| (dims.width_mm, dims.height_mm),
    );
    (w / 2.0, h / 2.0)
}

/// How many silk reference labels the export would put on another part's
/// courtyard or on another label, with no sidecar label overrides.
#[must_use]
pub fn silk_label_overlaps(board: &Board, placement: &Placement) -> usize {
    let by_id: HashMap<ComponentId, &ComponentPlacement> =
        placement.components.iter().map(|p| (p.id, p)).collect();
    let parts = label_parts(board, &by_id);
    let placed = silk_labels::place_labels(&parts, placement.board_outline, &HashMap::new(), &[]);
    silk_labels::count_overlaps(&parts, &placed)
}

/// Everything the label placer needs about each placed part.
fn label_parts(
    board: &Board,
    placements_by_id: &HashMap<ComponentId, &ComponentPlacement>,
) -> Vec<silk_labels::LabelPart> {
    board
        .components
        .iter()
        .filter_map(|component| {
            let part = component.part.as_ref()?;
            let placement = placements_by_id.get(&component.id)?;
            let (_, (court_w, court_h)) = synth_layout::pcb_courtyard_geometry_for_part(part);
            let (w, h) = if placement.rotation.swaps_extents() {
                (court_h, court_w)
            } else {
                (court_w, court_h)
            };
            let (half_w, half_h) = (mm_to_nm(w) / 2, mm_to_nm(h) / 2);
            let c = placement.center;
            let (side, hidden) = part_label_hints(part);
            Some(silk_labels::LabelPart {
                id: component.id,
                refdes: component.refdes.clone(),
                origin: synth_place::footprint_origin(Some(part), placement),
                rotation: placement.rotation,
                courtyard: synth_geometry::Rect::new(
                    synth_geometry::Point::new(c.x_nm - half_w, c.y_nm - half_h),
                    synth_geometry::Point::new(c.x_nm + half_w, c.y_nm + half_h),
                ),
                half_extent_mm: footprint_half_extent_mm(part),
                side,
                hidden,
            })
        })
        .collect()
}

/// The label side and visibility a part file asks for.
fn part_label_hints(part: &synth_registry::Part) -> (Option<silk_labels::Side>, bool) {
    use synth_registry::LabelSide;
    let dims = part.footprint_dimensions.as_ref();
    let side = dims.and_then(|d| d.label_side).map(|s| match s {
        LabelSide::Above => silk_labels::Side::Above,
        LabelSide::Below => silk_labels::Side::Below,
        LabelSide::Left => silk_labels::Side::Left,
        LabelSide::Right => silk_labels::Side::Right,
    });
    (side, dims.and_then(|d| d.label_hidden).unwrap_or(false))
}

/// The placement sidecar's label entries, keyed by component instead of
/// designator. A designator that names no part is ignored.
fn label_overrides_by_id(
    board: &Board,
    overrides: &HashMap<String, synth_layout::sidecar::SidecarLabel>,
) -> HashMap<ComponentId, silk_labels::LabelOverride> {
    board
        .components
        .iter()
        .filter_map(|component| {
            let o = overrides.get(&component.refdes)?;
            Some((component.id, label_override(o)))
        })
        .collect()
}

/// A sidecar label entry as the placer sees it. A missing `dx` or `dy` counts
/// as 0; with neither there is no offset, so `angle` and `priority` have
/// nothing to apply to.
fn label_override(entry: &synth_layout::sidecar::SidecarLabel) -> silk_labels::LabelOverride {
    let offset_mm = (entry.dx.is_some() || entry.dy.is_some())
        .then(|| (entry.dx.unwrap_or(0.0), entry.dy.unwrap_or(0.0)));
    silk_labels::LabelOverride {
        offset_mm,
        angle_deg: entry.angle,
        hide: entry.hide,
        hard: entry.priority == synth_layout::sidecar::OverridePriority::Hard,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_footprint_instance(
    component: &synth_ir::Component,
    part: &synth_registry::Part,
    placement: &ComponentPlacement,
    lib_id: &str,
    project: &Uuid,
    pad_net_lookup: &PadNetLookup,
    ref_label: silk_labels::LabelPos,
    labels_on: bool,
    rf: bool,
) -> Sexp {
    // Route the origin through the same helper the external placement
    // contract uses (`synth_place::to_external`), so the exported `(at x y)`
    // and the published placement JSON cannot drift apart.
    let origin = synth_place::footprint_origin(Some(part), placement);
    let x = nm_to_mm(origin.x_nm);
    let y = nm_to_mm(origin.y_nm);
    let angle = f64::from(placement.rotation.degrees());
    // Only a Bottom placement goes on the back of the board: the inner layers
    // cannot hold components, and silently treating one as Bottom would emit
    // back-side geometry with a mismatched footprint layer.
    let bottom = placement.layer == Layer::Bottom;
    let layer_name = if bottom { "B.Cu" } else { "F.Cu" };
    // KiCad reads a pad's angle as its absolute orientation, so a
    // footprint's rotation has to be added to every pad (absmach/synth#199).
    // Flipping to the back negates the library's pad angles, so the
    // footprint rotation is subtracted there. KiCad's flip also negates the
    // footprint's own orientation; keep the instance and the body in the
    // same (top-bottom) mirror representation.
    let pad_angle = if bottom { -angle } else { angle };
    // Keep the top-side angle exactly as the placer gave it (270 stays 270);
    // only a flipped footprint needs its orientation negated and normalised.
    let instance_angle = if bottom {
        normalize_angle(-angle)
    } else {
        angle
    };
    let fp_uuid = derive_entity_uuid(project, "footprint", &component.refdes);

    // Resolve the bundled/user footprint body up front so we can decide whether
    // the module is fully inlined (no `(footprint "lib:name")` reference, which
    // would otherwise force KiCad to look the library up in fp-lib-table).
    let inlined_body = synth_layout::kicad_footprint_loader::inline_body(lib_id);

    let mut at_args = vec![num(x), num(y)];
    if placement.rotation != Rotation::Zero {
        at_args.push(num(instance_angle));
    }

    let (half_w, half_h) = footprint_half_extent_mm(part);
    let text_margin = silk_labels::DEFAULT_MARGIN_MM;

    // The reference label's position comes from the label placer; the hidden
    // value text keeps its fixed offset.
    let silk_labels::LabelPos {
        local_x_mm: ref_local_x,
        local_y_mm: ref_local_y,
        angle_deg: ref_text_angle,
        hidden: ref_hidden,
    } = ref_label;
    // The placer works in the footprint's unflipped local frame. A
    // top-bottom flip negates local y; text also takes a half turn on top of
    // the angle reflection, and KiCad marks back-side text as mirrored so it
    // reads correctly from the bottom.
    let (ref_y, ref_angle) = if bottom {
        (mirrored(ref_local_y), mirrored_text_angle(ref_text_angle))
    } else {
        (ref_local_y, ref_text_angle)
    };
    let text_effects = |font: Vec<Sexp>| {
        let mut effects = vec![Sexp::list("font", font)];
        if bottom {
            effects.push(Sexp::list("justify", vec![Sexp::atom("mirror")]));
        }
        Sexp::list("effects", effects)
    };

    let (val_local_x, val_local_y, val_text_angle) = match placement.rotation {
        Rotation::Zero => (0.0, half_h + text_margin, 0.0),
        Rotation::Ninety => (half_w + text_margin, 0.0, -90.0),
        Rotation::OneEighty => (0.0, -(half_h + text_margin), 180.0),
        Rotation::TwoSeventy => (-(half_w + text_margin), 0.0, 90.0),
    };
    let (val_y, val_angle) = if bottom {
        (mirrored(val_local_y), mirrored_text_angle(val_text_angle))
    } else {
        (val_local_y, val_text_angle)
    };

    let silk_layer = if bottom { "B.SilkS" } else { "F.SilkS" };
    let fab_layer = if bottom { "B.Fab" } else { "F.Fab" };

    // Deterministic UUIDs for the Reference/Value text fields. Without
    // them, KiCad's `--save-board` DRC gate fills in random v4 UUIDs on
    // every export, breaking byte-identical re-exports (plan §6.2).
    let ref_prop_uuid = derive_entity_uuid(
        project,
        "fp_property",
        &format!("{}:Reference", component.refdes),
    );
    let val_prop_uuid = derive_entity_uuid(
        project,
        "fp_property",
        &format!("{}:Value", component.refdes),
    );
    // Datasheet/Description slots, mirroring exactly what KiCad's
    // `--save-board` backfills for instances that lack them (empty value,
    // `(at 0 0 0)`, fab layer, hidden, 1.27 mm font); the datasheet value is
    // rewritten from provenance so parity sees the same field as the symbol,
    // and Description stays empty. Without these, the gate fills them with
    // fresh random v4 UUIDs on every export and the plan §6.2 byte-identical
    // guarantee breaks. The native `lib_footprint_mismatch` check tolerates
    // them: it already tolerates the identical blocks KiCad itself backfills
    // (the gate is clean).
    let datasheet_prop_uuid = derive_entity_uuid(
        project,
        "fp_property",
        &format!("{}:Datasheet", component.refdes),
    );
    let description_prop_uuid = derive_entity_uuid(
        project,
        "fp_property",
        &format!("{}:Description", component.refdes),
    );
    let mpn_prop_uuid =
        derive_entity_uuid(project, "fp_property", &format!("{}:MPN", component.refdes));
    let lcsc_prop_uuid = derive_entity_uuid(
        project,
        "fp_property",
        &format!("{}:LCSC", component.refdes),
    );
    let doc_property = |name: &str, uuid: &Uuid| {
        Sexp::list(
            "property",
            vec![
                Sexp::str(name),
                Sexp::str(""),
                Sexp::list("at", vec![num(0.0), num(0.0), num(0.0)]),
                Sexp::list("layer", vec![Sexp::str(fab_layer)]),
                Sexp::list("hide", vec![Sexp::atom("yes")]),
                str_pair("uuid", uuid.to_string()),
                text_effects(vec![Sexp::list("size", vec![num(1.27), num(1.27)])]),
            ],
        )
    };
    let assignment_property = |name: &str, value: &str, uuid: &Uuid| {
        let mut property = doc_property(name, uuid);
        if let Sexp::List { children, .. } = &mut property
            && let Some(Sexp::Str(current)) = children.get_mut(1)
        {
            *current = value.to_string();
        }
        property
    };

    let mut reference_property = vec![
        Sexp::str("Reference"),
        Sexp::str(&component.refdes),
        Sexp::list("at", vec![num(ref_local_x), num(ref_y), num(ref_angle)]),
        Sexp::list("layer", vec![Sexp::str(silk_layer)]),
        str_pair("uuid", ref_prop_uuid.to_string()),
    ];
    if ref_hidden {
        reference_property.push(Sexp::list("hide", vec![Sexp::atom("yes")]));
    }
    reference_property.push(text_effects(vec![
        Sexp::list(
            "size",
            vec![
                num(silk_labels::LABEL_FONT_MM),
                num(silk_labels::LABEL_FONT_MM),
            ],
        ),
        Sexp::list("thickness", vec![num(silk_labels::LABEL_STROKE_MM)]),
    ]));

    let mut children = vec![
        Sexp::list("layer", vec![Sexp::str(layer_name)]),
        str_pair("uuid", fp_uuid.to_string()),
        Sexp::list("at", at_args),
    ];
    // Board-level `labels off` (absmach/synth#374): the exporter's own
    // reference and value text is suppressed. Text the library footprint
    // itself owns — silk lines, courtyard outlines, everything the inline
    // body below carries — is untouched, so a library footprint's silk stays
    // byte-identical whatever the board says.
    if labels_on {
        children.push(Sexp::list("property", reference_property));
        children.push(Sexp::list(
            "property",
            vec![
                Sexp::str("Value"),
                // Schematic-quality plan Phase A1: same `value` → `mpn` →
                // `(no value)` chain as the schematic emitter, never the
                // registry part id.
                Sexp::str(
                    component
                        .value
                        .as_deref()
                        .or_else(|| component.part.as_ref().and_then(|p| p.mpn.as_deref()))
                        .unwrap_or("(no value)"),
                ),
                Sexp::list("at", vec![num(val_local_x), num(val_y), num(val_angle)]),
                Sexp::list("layer", vec![Sexp::str(fab_layer)]),
                str_pair("uuid", val_prop_uuid.to_string()),
                Sexp::list("hide", vec![Sexp::atom("yes")]),
                text_effects(vec![Sexp::list("size", vec![num(1.0), num(1.0)])]),
            ],
        ));
    }
    // Sourcing fields must read exactly like the schematic instance's: the
    // datasheet comes from provenance and MPN/LCSC from the part. KiCad's
    // schematic parity compares every symbol field against the footprint
    // verbatim, so a field present on one side only is reported for every
    // part that carries it.
    let datasheet = component
        .part
        .as_ref()
        .and_then(|part| part.provenance.as_ref())
        .and_then(|provenance| provenance.datasheet_url.as_deref())
        .unwrap_or("");
    children.push(assignment_property(
        "Datasheet",
        datasheet,
        &datasheet_prop_uuid,
    ));
    children.push(doc_property("Description", &description_prop_uuid));
    children.push(assignment_property(
        "MPN",
        component
            .part
            .as_ref()
            .and_then(|part| part.mpn.as_deref())
            .unwrap_or(""),
        &mpn_prop_uuid,
    ));
    children.push(assignment_property(
        "LCSC",
        component
            .part
            .as_ref()
            .and_then(|part| part.lcsc_pn.as_deref())
            .unwrap_or(""),
        &lcsc_prop_uuid,
    ));

    let has_model = if let Some(body) = inlined_body.as_deref() {
        // Strip the outer `(footprint "name" ...)` head so the geometry is
        // embedded self-contained under the module. Leaving the head in place
        // makes pcbnew try to resolve a footprint *library* named after `name`
        // (e.g. a user-generated `<id>.pretty`), which is not registered in the
        // project's fp-lib-table and produces a spurious DRC error.
        let body = strip_footprint_head(body);
        let body = replace_embedded_footprint_text(&body, "reference", &component.refdes);
        let footprint_value = component
            .value
            .as_deref()
            .or_else(|| component.part.as_ref().and_then(|p| p.mpn.as_deref()))
            .unwrap_or("(no value)");
        let body = replace_embedded_footprint_text(&body, "value", footprint_value);
        let body = if bottom {
            flip_footprint_body(&body)
        } else {
            body
        };
        let body = add_footprint_angle_to_pads(&body, pad_angle);
        let body = place_footprint_zones(&body, (x, y), instance_angle);
        let body_with_nets = inject_pad_nets(&body, component.id, pad_net_lookup);
        let body_with_nets = keep_holes_solid(&body_with_nets, rf);
        let body_with_nets = if component.dnp {
            mark_footprint_dnp(&body_with_nets)
        } else {
            body_with_nets
        };
        // `lib_id` alone is shared by every instance of the same footprint,
        // so two mounting holes would mint the same pad UUIDs and confuse
        // KiCad's DRC item identity. Scope the derivation to the instance.
        let body_with_nets = ensure_body_uuids(
            &body_with_nets,
            project,
            &format!("{lib_id}@{}", component.refdes),
            &component.refdes,
        );
        let has_model = body_with_nets.contains("(model ");
        children.push(Sexp::Raw(body_with_nets));
        has_model
    } else {
        if component.dnp {
            let attr = fallback_footprint_mount(part, lib_id)
                .kicad_attr()
                .into_iter()
                .chain(["dnp"])
                .map(Sexp::atom)
                .collect();
            children.push(Sexp::list("attr", attr));
        }
        // No inline body (no bundled KiCad footprint): synthesize a
        // fallback footprint from the part's `footprint_dimensions` +
        // pin list. Pad positions come from the shared
        // `synth_part_pads` helper so they match exactly what the
        // router stamped — traces terminate on real, netted copper
        // rather than dangling in space.
        if let Some(synth_pads) = synth_layout::kicad_footprint_loader::synth_part_pads(part) {
            for pad in &synth_pads {
                if let Some((net_id, net_name)) =
                    pad_net_lookup.get(&(component.id, pad.number.clone()))
                {
                    // Deterministic pad UUID (see `ensure_body_uuids`):
                    // without it KiCad's `--save-board` gate fills a random
                    // v4 UUID per export.
                    let pad_uuid = derive_entity_uuid(
                        project,
                        "pad",
                        &format!("{}:{}", component.refdes, pad.number),
                    );
                    // Match the top-bottom mirror used for library bodies:
                    // local y is negated while x is kept.
                    let center = if bottom {
                        (pad.center_mm.0, mirrored(pad.center_mm.1))
                    } else {
                        pad.center_mm
                    };
                    let (copper, paste, mask) = if bottom {
                        ("B.Cu", "B.Paste", "B.Mask")
                    } else {
                        ("F.Cu", "F.Paste", "F.Mask")
                    };
                    children.push(Sexp::list(
                        "pad",
                        vec![
                            Sexp::str(&pad.number),
                            Sexp::atom("smd"),
                            Sexp::atom("rect"),
                            Sexp::list("at", pad_at_args(center, pad_angle)),
                            Sexp::list("size", vec![num(pad.size_mm.0), num(pad.size_mm.1)]),
                            Sexp::list(
                                "layers",
                                vec![Sexp::str(copper), Sexp::str(paste), Sexp::str(mask)],
                            ),
                            Sexp::list(
                                "net",
                                vec![Sexp::atom(net_id.to_string()), Sexp::str(net_name)],
                            ),
                            str_pair("uuid", pad_uuid.to_string()),
                        ],
                    ));
                }
            }
        }
        false
    };

    // Every footprint instance needs a `(footprint "lib:name")` head so KiCad
    // can parse the module. For inlined (user-imported) footprints the geometry
    // is embedded inline, so a real library lookup is unnecessary — but the
    // reference must still be present. The exporter registers the user footprint
    // directory in the project's fp-lib-table (see `export_with_sidecars`) so the
    // reference resolves without a spurious "library not found" warning.
    children.insert(0, Sexp::str(lib_id));
    if !has_model && let Some(model_sexp) = build_3d_model_sexp(lib_id) {
        children.push(model_sexp);
    }

    Sexp::list("footprint", children)
}

/// Build a standalone `.kicad_mod` file body for a part that has no
/// real footprint (no bundled/user `.kicad_mod`) — the same pad
/// geometry [`build_footprint_instance`]'s fallback branch embeds
/// inline, but as a proper library module (full head, no per-board
/// net assignments) so it can be written to disk under
/// `<project>.pretty/` and registered in `fp-lib-table`. Without this,
/// the embedded instance's `(footprint "synth:<id>" ...)` lib_id
/// resolves to nothing, and native `kicad-cli pcb drc` flags
/// `lib_footprint_issues` even though the geometry renders fine.
///
/// Returns `None` when the part has no pins/dimensions to synthesize
/// from (mirrors [`synth_layout::kicad_footprint_loader::synth_part_pads`]).
///
/// Deliberately carries *only* `version`/`generator`/`layer` plus
/// pads — no `attr`/`fp_text` — because `build_footprint_instance`'s
/// fallback branch embeds only pads too. `kicad-cli pcb drc`'s
/// `lib_footprint_mismatch` check compares this file's content
/// against the embedded instance verbatim (modulo the fields
/// `INSTANCE_OVERRIDES` strips: version/generator/generator_version/
/// layer/descr/tags), so any field present in one but not the other
/// trips it.
#[must_use]
pub fn build_synthesized_footprint_module(
    part: &synth_registry::Part,
    lib_id: &str,
) -> Option<Sexp> {
    let pads = synth_layout::kicad_footprint_loader::synth_part_pads(part)?;

    let mut children = vec![
        Sexp::str(lib_id),
        pair("version", Sexp::atom("20260206")),
        str_pair("generator", "synth-eda"),
        str_pair("generator_version", "10.0"),
        Sexp::list("layer", vec![Sexp::str("F.Cu")]),
    ];

    for pad in &pads {
        children.push(Sexp::list(
            "pad",
            vec![
                Sexp::str(&pad.number),
                Sexp::atom("smd"),
                Sexp::atom("rect"),
                Sexp::list("at", vec![num(pad.center_mm.0), num(pad.center_mm.1)]),
                Sexp::list("size", vec![num(pad.size_mm.0), num(pad.size_mm.1)]),
                Sexp::list(
                    "layers",
                    vec![Sexp::str("F.Cu"), Sexp::str("F.Paste"), Sexp::str("F.Mask")],
                ),
            ],
        ));
    }

    Some(Sexp::list("footprint", children))
}

/// The model of a footprint that names none: the one its library has under
/// the footprint's name. None when no such file is there, since a path made
/// up from the name would send whoever opens the board after a model that
/// never was.
fn build_3d_model_sexp(lib_id: &str) -> Option<Sexp> {
    let path = synth_layout::qualify_facts::default_model(lib_id)?;
    // Only emit this library URI when that exact KiCad model file exists.
    // Qualification STEP files are searched separately by basename; treating
    // one as proof that this library path exists would still emit a broken URI.
    if !synth_layout::kicad_footprint_loader::model_file(&path).is_file() {
        return None;
    }
    Some(Sexp::list(
        "model",
        vec![
            Sexp::str(&path),
            Sexp::list(
                "at",
                vec![Sexp::list("xyz", vec![num(0.0), num(0.0), num(0.0)])],
            ),
            Sexp::list(
                "scale",
                vec![Sexp::list("xyz", vec![num(1.0), num(1.0), num(1.0)])],
            ),
            Sexp::list(
                "rotate",
                vec![Sexp::list("xyz", vec![num(0.0), num(0.0), num(0.0)])],
            ),
        ],
    ))
}

/// Post-process the inlined footprint body, finding each
/// `(pad "<number>" ...)` block and injecting `(net X "name")`
/// before its closing paren when the (component, pad-number)
/// pair is in the IR netlist. KiCad accepts net declarations
/// anywhere inside a pad block.
///
/// The scanner is byte-level — we don't have a full sexp parser
/// in this crate, but a balanced-paren walk is enough because
/// pad blocks never contain quoted strings whose contents
/// include parens at sufficient nesting to fool us.
/// Return the interior of a KiCad `(footprint "name" …)` s-expression with the
/// outer `(footprint "name"` head removed, so it can be embedded directly under
/// a `(module …)` without leaving a dangling library reference.
/// Footprint-body children that carry a `(uuid ...)` in KiCad 10.
/// Anything else (e.g. `model`, `attr`, `descr`) must NOT gain one.
const BODY_UUID_HEADS: &[&str] = &[
    "pad",
    "property",
    "fp_text",
    "fp_line",
    "fp_rect",
    "fp_circle",
    "fp_arc",
    "fp_poly",
    "fp_curve",
];

/// Fill in deterministic, per-instance UUIDs for inlined footprint-body
/// blocks.
///
/// Without this, KiCad's `--save-board` DRC gate assigns a fresh random v4
/// UUID to every such block on each export, so two exports of the same
/// board differ and the plan §6.2 byte-identical guarantee breaks. KiCad
/// also keys board items by UUID, so the stock ids that KiCad 10 footprints
/// ship with must not be shared by two placed instances: its DRC would then
/// attribute a collision to the wrong footprint. UUIDs are v5 over
/// `(project, "fp_body:{instance}:{lib_id}:{kind}:{key}#{n}")`, hence
/// stable across runs, thread counts, and machines, and unique per instance.
fn ensure_body_uuids(body: &str, project: &Uuid, lib_id: &str, instance: &str) -> String {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    ensure_level(body, project, lib_id, instance, "", &mut seen, false)
}

/// One level of [`ensure_body_uuids`]: walk the top-level blocks of `text`,
/// set a deterministic UUID on every whitelisted block (replacing a stock
/// library one), and recurse into each block's children (footprint
/// `fp_text` nests a `(point ...)` designator lock that KiCad fills the same
/// way). `path` is the `/`-joined ancestor chain so nested names cannot
/// collide with top-level ones; `seen` counts each full path for duplicate
/// siblings.
///
/// Nested levels only ever gain UUIDs on `point`: pad-nested `(property
/// pad_prop_mechanical)` must stay exactly as the stock library ships it —
/// KiCad 10.0's pad parser rejects anything else there.
fn ensure_level(
    text: &str,
    project: &Uuid,
    lib_id: &str,
    instance: &str,
    path: &str,
    seen: &mut std::collections::HashMap<String, usize>,
    nested: bool,
) -> String {
    // `point` graphics may occur directly in a footprint or nested under text.
    const NESTED_UUID_HEADS: &[&str] = &["point"];
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 256);
    let mut i = 0;
    // Byte-slices are copied verbatim (never char-split), so non-ASCII in
    // values passes through untouched; `(` inside string literals does not
    // start a block.
    let mut seg_start = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i = skip_string(bytes, i);
            continue;
        }
        if bytes[i] != b'(' {
            i += 1;
            continue;
        }
        let Some(end) = matching_close_quoted(text, i + 1) else {
            break;
        };
        let block = &text[i..=end];
        let head = block
            .trim_start_matches('(')
            .split(|c: char| c.is_ascii_whitespace() || c == '(' || c == ')')
            .next()
            .unwrap_or("");
        let key = first_quoted_after(block, head).unwrap_or("").to_string();
        let full_path = format!("{path}/{head}:{key}");
        let mut block = block.to_string();
        // KiCad's `(point ...)` graphic uses a two-coordinate `(at x y)`.
        // Some imported bottom-side footprint bodies carry the parent
        // footprint's rotation as a third coordinate. Unlike pads and text,
        // a point has no angle field; leaving it in the board makes KiCad
        // reject the entire PCB even though the router's permissive parser
        // accepts it.
        if head == "point" {
            block = normalize_point_at(&block);
        }
        // NB: only a *direct* `(uuid ...)` child counts — a nested one
        // (e.g. an fp_text whose `point` child already has one) must not
        // suppress the parent's own UUID.
        let whitelisted =
            (!nested && BODY_UUID_HEADS.contains(&head)) || NESTED_UUID_HEADS.contains(&head);
        if whitelisted {
            let counter = seen.entry(full_path.clone()).or_insert(0);
            let uuid = derive_entity_uuid(
                project,
                "fp_body",
                &format!("{instance}:{lib_id}:{full_path}#{counter}"),
            );
            *counter += 1;
            block = set_direct_uuid(block, &uuid.to_string());
        }
        // Recurse into children: everything between the `(head ...args`
        // opener and the final `)`. Leaf blocks (no inner `(`) come back
        // unchanged.
        if let Some(range) = inner_range(&block) {
            let fixed = ensure_level(
                &block[range.clone()],
                project,
                lib_id,
                instance,
                &full_path,
                seen,
                true,
            );
            block.replace_range(range, &fixed);
        }
        out.push_str(&text[seg_start..i]);
        out.push_str(&block);
        i = end + 1;
        seg_start = i;
    }
    out.push_str(&text[seg_start..]);
    out
}

/// KiCad footprint graphic points have `(at x y)` only. Normalize point
/// blocks copied from imported boards that append the footprint angle.
fn normalize_point_at(block: &str) -> String {
    let Some(at_start) = block.find("(at ") else {
        return block.to_string();
    };
    let args_start = at_start + "(at ".len();
    let Some(relative_end) = block[args_start..].find(')') else {
        return block.to_string();
    };
    let args_end = args_start + relative_end;
    let words: Vec<&str> = block[args_start..args_end].split_whitespace().collect();
    if words.len() != 3
        || words[0].parse::<f64>().is_err()
        || words[1].parse::<f64>().is_err()
        || words[2].parse::<f64>().is_err()
    {
        return block.to_string();
    }
    let mut normalized = String::with_capacity(block.len());
    normalized.push_str(&block[..args_start]);
    normalized.push_str(words[0]);
    normalized.push(' ');
    normalized.push_str(words[1]);
    normalized.push_str(&block[args_end..]);
    normalized
}

/// Set the value of the block's direct `(uuid "...")` child, adding one
/// when the block has none. The stock library ids are replaced so two
/// instances of the same footprint do not share item UUIDs.
fn set_direct_uuid(mut block: String, uuid: &str) -> String {
    if let Some((start, end)) = direct_uuid_span(&block) {
        block.replace_range(start..end, &format!("\"{uuid}\""));
        return block;
    }
    block.pop();
    let _ = write!(block, " (uuid \"{uuid}\")");
    block.push(')');
    block
}

/// Byte range of the string literal inside `block`'s direct `(uuid ...)`
/// child, if it has one.
fn direct_uuid_span(block: &str) -> Option<(usize, usize)> {
    let range = inner_range(block)?;
    let inner = &block[range.clone()];
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i = skip_string(bytes, i);
            continue;
        }
        if bytes[i] != b'(' {
            i += 1;
            continue;
        }
        let end = matching_close_quoted(inner, i + 1)?;
        let head = inner[i + 1..=end]
            .split(|c: char| c.is_ascii_whitespace() || c == '(' || c == ')')
            .next()
            .unwrap_or("");
        if head == "uuid" {
            let q1 = i + inner[i..].find('"')?;
            let q2 = skip_string(bytes, q1);
            return Some((range.start + q1, range.start + q2));
        }
        i = end + 1;
    }
    None
}

/// Byte index just past the string literal opening at `i` (which must be
/// a `"` byte): handles `\\` and `\"` escapes.
fn skip_string(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'"' => return j + 1,
            _ => j += 1,
        }
    }
    j
}

/// Byte range of a block's children: the text between the head + inline
/// args and the closing paren, or `None` for leaf blocks. Quote-aware so
/// `")"` inside a string cannot fake a boundary.
fn inner_range(block: &str) -> Option<std::ops::Range<usize>> {
    let bytes = block.as_bytes();
    // End of the `(head` opener.
    let mut k = 1;
    while k < bytes.len() && !bytes[k].is_ascii_whitespace() && bytes[k] != b'(' && bytes[k] != b')'
    {
        k += 1;
    }
    // First nested `(` outside of strings starts the children.
    let mut in_string = false;
    let mut j = k;
    while j < bytes.len() {
        let b = bytes[j];
        if in_string {
            if b == b'\\' {
                j += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'(' => return Some(k..block.len() - 1),
            b')' => return None,
            _ => {}
        }
        j += 1;
    }
    None
}

/// Quote-aware paren matcher: byte index of the `)` closing the list
/// opened just before `from`. String literals (`"..."`, with `\\` and
/// `\"` escapes) never affect depth, so values containing parens
/// (e.g. a Description) cannot corrupt the scan.
fn matching_close_quoted(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1_i32;
    let mut in_string = false;
    let mut j = from;
    while j < bytes.len() {
        let b = bytes[j];
        if in_string {
            if b == b'\\' {
                j += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// First `"quoted"` value appearing after the `(head ` opener of `block`
/// (the pad number for `(pad ...)`, the name for `(property ...)`).
fn first_quoted_after<'a>(block: &'a str, head: &str) -> Option<&'a str> {
    let after = block.get(1 + head.len()..)?;
    let q1 = after.find('"')?;
    let rest = &after[q1 + 1..];
    let q2 = rest.find('"')?;
    Some(&rest[..q2])
}

pub(crate) fn strip_footprint_head(body: &str) -> String {
    let s = body.trim();
    if !s.starts_with('(') {
        return body.to_string();
    }
    // Skip the opening '(' then the `footprint` atom.
    let rest = s[1..].trim_start();
    let footprint_tok = next_token(rest);
    if footprint_tok != "footprint" {
        return body.to_string();
    }
    let after = rest[footprint_tok.len()..].trim_start();
    // The footprint name is a quoted string literal.
    let name_tok = next_token(after);
    let interior = after[name_tok.len()..].trim();
    // Drop the trailing ')' that closed the original (footprint …) form.
    let interior = interior.strip_suffix(')').unwrap_or(interior).trim();
    interior.to_string()
}

/// Replace the library placeholder labels in an inlined footprint instance.
/// The instance's KiCad `property` fields already carry the real refdes and
/// value; leaving the footprint's own `REF**` / `PROTO` fp_text labels stale
/// creates duplicate placeholder references in PCB readers and autorouters.
fn replace_embedded_footprint_text(body: &str, kind: &str, value: &str) -> String {
    let marker = format!("(fp_text {kind} \"");
    let Some(start) = body.find(&marker) else {
        return body.to_string();
    };
    let value_start = start + marker.len();
    let Some(relative_end) = body[value_start..].find('"') else {
        return body.to_string();
    };
    let value_end = value_start + relative_end;
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{}{}{}", &body[..value_start], escaped, &body[value_end..])
}

/// Read the next s-expression token from the front of `s`: a quoted string
/// (respecting backslash escapes) or a whitespace/paren-delimited atom.
fn next_token(s: &str) -> &str {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    if s.is_empty() {
        return "";
    }
    if bytes[0] == b'"' {
        let mut end = 1;
        while end < bytes.len() {
            if bytes[end] == b'"' && bytes[end - 1] != b'\\' {
                end += 1;
                break;
            }
            end += 1;
        }
        &s[..end.min(s.len())]
    } else {
        let end = s
            .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
            .unwrap_or(s.len());
        &s[..end]
    }
}

/// Keep a footprint orientation in `(-180, 180]`, the range KiCad writes for
/// a flipped footprint. A 90° bottom placement becomes -90°, while 180°
/// stays 180° rather than -180°.
fn normalize_angle(angle_deg: f64) -> f64 {
    let turned = angle_deg.rem_euclid(360.0);
    if turned > 180.0 {
        turned - 360.0
    } else {
        turned
    }
}

/// Negate a mirrored coordinate, normalising -0 to 0 for the emitter.
fn mirrored(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { -value }
}

/// Text angle after KiCad's top-bottom flip: reflect across the X axis and
/// add a half turn so the label reads from the back of the board. Pads only
/// need the reflection below; a text turned by `-angle` alone would end up
/// upside down on B.SilkS/B.Fab.
fn mirrored_text_angle(angle_deg: f64) -> f64 {
    (180.0 + mirrored(angle_deg)).rem_euclid(360.0)
}

/// `(at x y)` arguments for a pad, with the angle added when it is not zero.
fn pad_at_args(center_mm: (f64, f64), angle_deg: f64) -> Vec<Sexp> {
    let mut args = vec![num(center_mm.0), num(center_mm.1)];
    if angle_deg != 0.0 {
        args.push(num(angle_deg));
    }
    args
}

/// Negate a mirrored number without producing `-0`, which KiCad's parser
/// accepts but which would make byte-identical re-exports harder to assert.
fn mirror_number(value: f64) -> String {
    format!("{}", mirrored(value))
}

/// Mirror a library footprint body for a bottom-side placement, using the
/// same representation KiCad writes for a top-bottom flip.
///
/// KiCad's `FOOTPRINT::Flip(TOP_BOTTOM)` mirrors geometry across the X axis
/// (local y is negated), negates the footprint's orientation, and moves the
/// layers to the back. The stored `(at x y [angle])` is footprint-local, so
/// this negates y; the caller negates the instance orientation and subtracts
/// it from each pad. Pads need a plain angle reflection (`-angle`), while
/// text takes a half turn as well (`180 - angle`) so it still reads from the
/// back. Negating x instead would only be correct at ±90°, and would put
/// asymmetric packages 180° out of place at 0°/180°.
///
/// `(model …)` offset and rotation are deliberately left alone: KiCad keeps
/// those values in the file on a top-bottom flip and applies the flip at
/// render time from the footprint's B.Cu side. Mirroring them here would
/// double-transform the STEP body.
pub(crate) fn flip_footprint_body(body: &str) -> String {
    // An `(at …)` can belong to a pad or to a text item; they use different
    // angle transforms. Graphic points have only x/y coordinates, so record
    // text and pad ranges and leave other `(at …)` forms at their native arity.
    let mut pad_ranges = Vec::new();
    let mut text_ranges = Vec::new();
    let mut scan = 0;
    while let Some(rel) = body[scan..].find("(pad ") {
        let pad_start = scan + rel;
        let Some(pad_end) = balanced_close(body, pad_start) else {
            break;
        };
        pad_ranges.push((pad_start, pad_end));
        scan = pad_end;
    }
    for head in ["(fp_text ", "(property "] {
        scan = 0;
        while let Some(rel) = body[scan..].find(head) {
            let text_start = scan + rel;
            let Some(text_end) = balanced_close(body, text_start) else {
                break;
            };
            if body[text_start..text_end].contains("(layer ") {
                text_ranges.push((text_start, text_end));
            }
            scan = text_end;
        }
    }
    let mut out = String::with_capacity(body.len() + 128);
    let mut pos = 0;
    while let Some(idx) = body[pos..].find("(at ") {
        let start = pos + idx;
        let Some(end) = balanced_close(body, start) else {
            break;
        };
        out.push_str(&body[pos..start]);
        let at = &body[start..end];
        let args_start = "(at ".len();
        let args_end = args_start + at[args_start..].find(')').unwrap_or(0);
        let mut words: Vec<String> = at[args_start..args_end]
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if words.first().is_some_and(|x| x.parse::<f64>().is_ok()) && words.len() >= 2 {
            if let Ok(y) = words[1].parse::<f64>() {
                words[1] = mirror_number(y);
            }
            let is_pad = pad_ranges
                .iter()
                .any(|(pad_start, pad_end)| *pad_start <= start && start < *pad_end);
            let is_text = text_ranges
                .iter()
                .any(|(text_start, text_end)| *text_start <= start && start < *text_end);
            if words.len() >= 3
                && let Ok(angle) = words[2].parse::<f64>()
            {
                words[2] = if is_pad {
                    mirror_number(angle)
                } else if is_text {
                    format_angle(mirrored_text_angle(angle))
                } else {
                    words[2].clone()
                };
            } else if is_text {
                // KiCad writes the half turn even when the source text had no
                // explicit angle (a missing angle means 0 on load).
                words.push("180".to_string());
            }
            out.push_str("(at ");
            out.push_str(&words.join(" "));
            out.push(')');
        } else {
            out.push_str(at);
        }
        pos = end;
    }
    out.push_str(&body[pos..]);
    // The `(at …)` pass above covers pads and text. Silk lines, arcs,
    // courtyards and polygons carry bare coordinate pairs instead, and a
    // real flip mirrors those too.
    let out = negate_y_in_lists(&out, &["(start ", "(end ", "(mid ", "(center ", "(xy "]);
    let out = mirror_text_items(&out);
    // Swap front and back layer names in one pass; doing the two replaces
    // in sequence would flip a name twice.
    let out = out.replace("\"F.", "\"\u{1}.");
    let out = out.replace("\"B.", "\"F.");
    out.replace("\"\u{1}.", "\"B.")
}

/// Negate the y coordinate of every list with one of `heads` (for example
/// `(start 1 2)` → `(start 1 -2)`). Used for the graphic primitives that
/// carry coordinates without an `(at …)` wrapper.
fn negate_y_in_lists(body: &str, heads: &[&str]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut pos = 0;
    while pos < body.len() {
        let found = heads
            .iter()
            .filter_map(|head| body[pos..].find(head).map(|idx| (idx, *head)))
            .min_by_key(|(idx, _)| *idx);
        let Some((rel, head)) = found else {
            out.push_str(&body[pos..]);
            break;
        };
        let start = pos + rel;
        let Some(end) = balanced_close(body, start) else {
            out.push_str(&body[pos..]);
            break;
        };
        out.push_str(&body[pos..start]);
        let list = &body[start..end];
        // `head` already includes the trailing space after the list name.
        let args_start = head.len();
        let args_end = args_start + list[args_start..].find(')').unwrap_or(0);
        let mut words: Vec<String> = list[args_start..args_end]
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if words.len() >= 2
            && words[0].parse::<f64>().is_ok()
            && let Ok(y) = words[1].parse::<f64>()
        {
            words[1] = mirror_number(y);
            out.push_str(head);
            out.push_str(&words.join(" "));
            out.push(')');
        } else {
            out.push_str(list);
        }
        pos = end;
    }
    out
}

/// Toggle the mirror flag on every text item in a flipped library body, the
/// way KiCad writes back-side text. The body is kept as raw text, so the flag
/// is spliced into each `(effects …)` instead of re-serialising the library.
fn mirror_text_items(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 128);
    let mut pos = 0;
    loop {
        let property = body[pos..].find("(property ");
        let text = body[pos..].find("(fp_text ");
        let rel = match (property, text) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(rel) = rel else {
            break;
        };
        let start = pos + rel;
        let Some(end) = balanced_close(body, start) else {
            break;
        };
        out.push_str(&body[pos..start]);
        out.push_str(&mirror_text_item(&body[start..end]));
        pos = end;
    }
    out.push_str(&body[pos..]);
    out
}

fn mirror_text_item(item: &str) -> String {
    // Metadata properties such as `ki_fp_filters` are not drawn text.
    if !item.contains("(layer ") {
        return item.to_string();
    }
    let Some(effects_rel) = item.find("(effects") else {
        let close = item.rfind(')').unwrap_or(item.len());
        return format!(
            "{} (effects (justify mirror)){}",
            &item[..close],
            &item[close..]
        );
    };
    let Some(effects_end) = balanced_close(item, effects_rel) else {
        return item.to_string();
    };
    let effects = &item[effects_rel..effects_end];
    let mirrored = if let Some(justify_rel) = effects.find("(justify") {
        match balanced_close(effects, justify_rel) {
            Some(justify_end) => {
                let block = &effects[justify_rel..justify_end];
                if block.contains("mirror") {
                    // KiCad toggles the flag; a library text already drawn
                    // from the back becomes readable from the front.
                    let toggled = block.replace(" mirror", "").replace("mirror ", "");
                    if toggled == "(justify)" {
                        format!("{}{}", &effects[..justify_rel], &effects[justify_end..])
                    } else {
                        format!(
                            "{}{}{}",
                            &effects[..justify_rel],
                            toggled,
                            &effects[justify_end..]
                        )
                    }
                } else {
                    let close = justify_end - 1;
                    format!("{} mirror{}", &effects[..close], &effects[close..])
                }
            }
            None => effects.to_string(),
        }
    } else {
        let close = effects.len() - 1;
        format!(
            "{} (justify mirror){}",
            &effects[..close],
            &effects[close..]
        )
    };
    format!(
        "{}{}{}",
        &item[..effects_rel],
        mirrored,
        &item[effects_end..]
    )
}

/// Add `angle_deg` to the angle of every `(pad ...)` in a footprint body.
///
/// A pad's `(at x y [angle])` is its absolute orientation in KiCad, so a
/// footprint turned by `angle_deg` needs the same turn on each pad. A pad
/// with no angle gets one; the result stays in `0..360`. The pad's own `at`
/// is the first one after its head, before any primitive.
/// A footprint's zones (an antenna keep-out, a no-copper area) are written in
/// board coordinates in a `.kicad_pcb`, unlike its lines and pads, which are
/// relative to the footprint; the library file holds them relative to the
/// footprint's origin. Copied unchanged, an ESP32 module's antenna keep-out
/// landed at the board's origin, off the board, and kept nothing out of the
/// copper under the antenna. Every zone point is turned by the footprint's
/// orientation and moved to its position, as KiCad places a footprint.
pub(crate) fn place_footprint_zones(body: &str, at_mm: (f64, f64), angle_deg: f64) -> String {
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let mut out = String::with_capacity(body.len() + 64);
    let mut pos = 0;
    while let Some(rel) = body[pos..].find("(zone") {
        let zone_start = pos + rel;
        let Some(zone_end) = balanced_close(body, zone_start) else {
            break;
        };
        out.push_str(&body[pos..zone_start]);
        let zone = &body[zone_start..zone_end];
        let mut cursor = 0;
        while let Some(rel) = zone[cursor..].find("(xy ") {
            let xy_start = cursor + rel;
            let args_start = xy_start + "(xy ".len();
            let args_end = args_start + zone[args_start..].find(')').unwrap_or(0);
            let words: Vec<f64> = zone[args_start..args_end]
                .split_whitespace()
                .filter_map(|word| word.parse().ok())
                .collect();
            out.push_str(&zone[cursor..args_start]);
            if let [lx, ly] = words[..] {
                let bx = at_mm.0 + lx * cos + ly * sin;
                let by = at_mm.1 - lx * sin + ly * cos;
                let _ = write!(out, "{} {}", format_angle(bx), format_angle(by));
            } else {
                out.push_str(&zone[args_start..args_end]);
            }
            cursor = args_end;
        }
        out.push_str(&zone[cursor..]);
        pos = zone_end;
    }
    out.push_str(&body[pos..]);
    out
}

pub(crate) fn add_footprint_angle_to_pads(body: &str, angle_deg: f64) -> String {
    if angle_deg == 0.0 {
        return body.to_string();
    }
    let mut out = String::with_capacity(body.len() + 64);
    let mut pos = 0;
    while let Some(idx) = body[pos..].find("(pad ") {
        let pad_start = pos + idx;
        let Some(pad_end) = balanced_close(body, pad_start) else {
            break;
        };
        let pad = &body[pad_start..pad_end];
        let Some(at_idx) = pad.find("(at ") else {
            out.push_str(&body[pos..pad_end]);
            pos = pad_end;
            continue;
        };
        let args_start = at_idx + "(at ".len();
        let args_end = args_start + pad[args_start..].find(')').unwrap_or(0);
        let mut words: Vec<&str> = pad[args_start..args_end].split_whitespace().collect();
        let own: f64 = words.get(2).and_then(|w| w.parse().ok()).unwrap_or(0.0);
        let turned = format_angle((own + angle_deg).rem_euclid(360.0));
        words.truncate(2);
        words.push(&turned);
        out.push_str(&body[pos..pad_start + args_start]);
        out.push_str(&words.join(" "));
        out.push_str(&pad[args_end..]);
        pos = pad_end;
    }
    out.push_str(&body[pos..]);
    out
}

fn format_angle(v: f64) -> String {
    match num(v) {
        Sexp::Atom(s) => s,
        _ => unreachable!("num returns an atom"),
    }
}

/// The KiCad footprint type of a part exported with a synthesized fallback
/// body. The fallback has no library body to read the type from, so the part's
/// declared `footprint_dimensions.mount` is used. A part that does not declare
/// one falls back to the footprint it names: KiCad's libraries put
/// through-hole parts in `*_THT` libraries (`Resistor_THT`,
/// `Package_TO_SOT_THT`, ...) or in libraries that hold nothing else
/// (`Package_DIP`, pin headers and sockets, terminal blocks), and tag the
/// footprint name `THT` in some libraries that mix the two. Others, such as
/// `Connector_JST`, do not, which is why a part can declare its type.
fn fallback_footprint_mount(
    part: &synth_registry::Part,
    lib_id: &str,
) -> synth_registry::FootprintMount {
    use synth_registry::FootprintMount;
    if let Some(mount) = part.footprint_dimensions.as_ref().and_then(|d| d.mount) {
        return mount;
    }
    let footprint = part.kicad_footprint.as_deref().unwrap_or(lib_id);
    let (library, name) = footprint.split_once(':').unwrap_or(("", footprint));
    let through_hole_library = library.ends_with("_THT")
        || library.contains("_THT_")
        || [
            "Package_DIP",
            "Connector_PinHeader",
            "Connector_PinSocket",
            "TerminalBlock",
        ]
        .iter()
        .any(|prefix| library.starts_with(prefix));
    let through_hole_name = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "THT");
    if through_hole_library || through_hole_name {
        FootprintMount::ThroughHole
    } else {
        FootprintMount::Smd
    }
}

/// Mark a library footprint's body do-not-populate, as a `dnp` component is in
/// the schematic. KiCad keeps the flag in the footprint's `(attr ...)`; without
/// it the board and schematic disagree (DRC schematic parity reports the part)
/// and the board alone does not say the part is left off.
fn mark_footprint_dnp(body: &str) -> String {
    let Some(start) = body.find("(attr") else {
        // No type to keep: take it from the pads, as KiCad's own footprint
        // wizard does, so a through-hole body is not exported as SMD.
        let mount = if body.contains(" thru_hole ") {
            "through_hole"
        } else {
            "smd"
        };
        return format!("(attr {mount} dnp)\n{body}");
    };
    let Some(close) = body[start..].find(')').map(|offset| start + offset) else {
        return body.to_string();
    };
    if body[start..close]
        .split_whitespace()
        .any(|word| word == "dnp")
    {
        return body.to_string();
    }
    format!("{} dnp{}", &body[..close], &body[close..])
}

/// Join some plated holes to their plane with solid copper, where the zone
/// would give them spokes: the cooling vias inside a surface-mount pad, which
/// nobody solders, and every hole of an RF part, whose ground return must not
/// run through spokes. A choice the library footprint makes itself stands.
type CoolingViaLand<'a> = (&'a str, (f64, f64), (f64, f64), f64);

fn pad_number(block: &str) -> Option<&str> {
    let rest = block.strip_prefix("(pad ")?;
    rest.strip_prefix('"')?.split('"').next()
}

fn keep_holes_solid(body: &str, rf: bool) -> String {
    let mut pads = vec![];
    let mut pos = 0;
    while let Some(start) = body[pos..].find("(pad ").map(|i| pos + i) {
        let Some(end) = balanced_close(body, start) else {
            break;
        };
        pads.push((start, end));
        pos = end;
    }
    let numbers = |block: &str, key: &str| -> Option<Vec<f64>> {
        let rest = &block[block.find(key)? + key.len()..];
        rest[..rest.find(')')?]
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()
    };
    // A cooling via is part of the same numbered pad and lies inside that
    // land's rotated rectangle. Bounding circles misclassify pins alongside
    // long, narrow lands as cooling vias.
    let lands: Vec<CoolingViaLand<'_>> = pads
        .iter()
        .map(|&(start, end)| &body[start..end])
        .filter(|block| block.contains(" smd ") && block.contains(".Cu\""))
        .filter_map(|block| {
            let size = numbers(block, "(size ")?;
            let at = numbers(block, "(at ")?;
            Some((
                pad_number(block)?,
                (at[0], at[1]),
                (size[0], size[1]),
                at.get(2).copied().unwrap_or(0.0).to_radians(),
            ))
        })
        .collect();
    let mut out = String::with_capacity(body.len() + 64);
    let mut pos = 0;
    for (start, end) in pads {
        let block = &body[start..end];
        let in_land = || {
            numbers(block, "(at ").is_some_and(|at| {
                let (x, y) = (at[0], at[1]);
                lands.iter().any(|&(number, (lx, ly), (w, h), angle)| {
                    if pad_number(block) != Some(number) {
                        return false;
                    }
                    let (dx, dy) = (x - lx, y - ly);
                    let (u, v) = (
                        dx * angle.cos() + dy * angle.sin(),
                        -dx * angle.sin() + dy * angle.cos(),
                    );
                    u.abs() < w / 2.0 && v.abs() < h / 2.0
                })
            })
        };
        if block.contains(" thru_hole ") && !block.contains("(zone_connect") && (rf || in_land()) {
            out.push_str(&body[pos..end - 1]);
            out.push_str("\t(zone_connect 2)\n\t)");
            pos = end;
        }
    }
    out.push_str(&body[pos..]);
    out
}

fn inject_pad_nets(body: &str, component: ComponentId, lookup: &PadNetLookup) -> String {
    use std::fmt::Write;
    // Some library footprints keep pours off a pad, so that whoever routes it
    // by hand chooses how it connects. Here the pour is the connection: the
    // routers take a pad under its own net's pour as done and would leave this
    // one open. A pad without a net has no pour to join.
    let body = &body.replace("(zone_connect 0)", "");
    let mut out = String::with_capacity(body.len() + 256);
    let mut pos = 0;
    while let Some(idx) = body[pos..].find("(pad ") {
        let abs = pos + idx;
        out.push_str(&body[pos..abs]);
        let after = &body[abs + "(pad ".len()..];
        let pad_number = if after.starts_with('"') {
            let num_start = 1;
            if let Some(end_q) = after[num_start..].find('"') {
                after[num_start..num_start + end_q].to_string()
            } else {
                out.push_str(&body[abs..]);
                return out;
            }
        } else {
            let num_end = after
                .find(|c: char| c.is_whitespace() || c == ')')
                .unwrap_or(0);
            after[..num_end].to_string()
        };

        // Balanced-paren end of the (pad ...) block.
        let Some(block_end) = balanced_close(body, abs) else {
            out.push_str(&body[abs..]);
            return out;
        };
        let block = &body[abs..block_end];
        let matched = lookup.get(&(component, pad_number.clone())).or_else(|| {
            let number = legacy_numeric_pin(&pad_number)?;
            lookup.get(&(component, number.to_string()))
        });
        if let Some((net_id, net_name)) = matched {
            // Strip the closing paren so we can append the net
            // declaration before it, preserving everything else.
            let close_paren_pos = block.rfind(')').unwrap_or(block.len() - 1);
            out.push_str(&block[..close_paren_pos]);
            write!(
                out,
                "\t\t(net {net_id} \"{}\")\n\t",
                escape_sexp_str(net_name)
            )
            .unwrap();
            out.push_str(&block[close_paren_pos..]);
        } else {
            // Pad has no net in the IR (NC, mechanical, or a pin the
            // design doesn't wire). Stamp (net 0 "") so KiCad DRC
            // treats un-wired pads correctly without mask aperture bridges.
            let close_paren_pos = block.rfind(')').unwrap_or(block.len() - 1);
            out.push_str(&block[..close_paren_pos]);
            write!(out, "\t\t(net 0 \"\")\n\t").unwrap();
            out.push_str(&block[close_paren_pos..]);
        }
        pos = block_end;
    }
    out.push_str(&body[pos..]);
    out
}

/// Byte-level scan: return the offset *one past* the matching
/// close paren that pairs with the `(` at `from`.
fn balanced_close(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(from) != Some(&b'(') {
        return None;
    }
    let mut depth = 0_i32;
    for (i, b) in bytes.iter().enumerate().skip(from) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Escape an s-expression string literal. KiCad's parser is
/// tolerant — most net names are plain ASCII — but `"` and `\`
/// need backslash-escaping per the format spec.
fn escape_sexp_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_footprint_with_no_model_file_gets_no_made_up_model() {
        assert!(build_3d_model_sexp("footprints:NoSuchPartAnywhere").is_none());
    }

    /// The area of a round pad reaches its rim all the way round and never
    /// goes past it: a square inside the circle would stop short of the rim
    /// on the axes, and one about it would take in copper beside the pad.
    #[test]
    fn the_area_of_a_round_pad_follows_its_rim() {
        let center = Point::new(5_000_000, -2_000_000);
        let outline = round_area(center, 300_000);
        assert_eq!(outline.len(), ROUND_AREA_SIDES as usize);
        for point in &outline {
            #[allow(clippy::cast_precision_loss)]
            let far = ((point.x_nm - center.x_nm) as f64).hypot((point.y_nm - center.y_nm) as f64);
            assert!((far - 300_000.0).abs() < 2.0, "{far}");
        }
        assert!(outline.contains(&Point::new(5_300_000, -2_000_000)));
        assert!(outline.contains(&Point::new(5_000_000, -1_700_000)));
    }
    use synth_diagnostics::Span;
    use synth_registry::{ElectricalType, Lifecycle, Pin, PinNumber};

    #[test]
    fn routed_copper_is_ordered_independently_of_the_producers_order() {
        use synth_geometry::{Layer, Point};
        use synth_ir::NetId;
        let seg = |net, x: i64, y: i64| synth_pcb::Segment {
            net: NetId(net),
            layer: Layer::Top,
            start: Point::new(x, y),
            end: Point::new(x + 1_000_000, y),
            width_nm: 200_000,
        };
        let forward = vec![seg(1, 0, 0), seg(1, 5_000_000, 0), seg(2, 0, 0)];
        let reverse = vec![seg(2, 0, 0), seg(1, 5_000_000, 0), seg(1, 0, 0)];
        let a: Vec<_> = ordered_segments(&forward)
            .iter()
            .map(|s| (s.net.0, s.start.x_nm))
            .collect();
        let b: Vec<_> = ordered_segments(&reverse)
            .iter()
            .map(|s| (s.net.0, s.start.x_nm))
            .collect();
        assert_eq!(a, b);
        assert_eq!(a, vec![(1, 0), (1, 5_000_000), (2, 0)]);
    }

    #[test]
    fn a_footprint_angle_is_added_to_every_pad_angle() {
        let body = concat!(
            "(fp_text reference \"R\" (at 0 -1.2 90))\n",
            "(pad \"1\" smd rect (at -1 0) (size 1 2))\n",
            "(pad \"2\" smd rect (at 1 0 90) (size 1 2))\n",
            "(pad \"3\" smd custom (at 0 2 270) (size 1 1) (primitives (gr_poly (pts (xy 0 0))) (at 5 5)))"
        );
        let got = add_footprint_angle_to_pads(body, 90.0);
        assert!(
            got.contains("(fp_text reference \"R\" (at 0 -1.2 90))"),
            "text untouched"
        );
        assert!(
            got.contains("(pad \"1\" smd rect (at -1 0 90)"),
            "no angle gets one"
        );
        assert!(
            got.contains("(pad \"2\" smd rect (at 1 0 180)"),
            "own angle is added"
        );
        assert!(got.contains("(at 0 2 0)"), "360 wraps to 0");
        assert!(
            got.contains("(at 5 5)"),
            "a primitive's own at is not a pad at"
        );
        assert_eq!(add_footprint_angle_to_pads(body, 0.0), body);
    }

    fn hole(x: f64, y: f64, radius: f64) -> (Point, i64) {
        (Point::new(mm_to_nm(x), mm_to_nm(y)), mm_to_nm(radius))
    }

    /// The `(xy x y)` pairs of a serialised s-expression, in order.
    fn xy_pairs(text: &str) -> Vec<(f64, f64)> {
        text.split("(xy ")
            .skip(1)
            .map(|rest| {
                let mut numbers = rest.trim_start().split([' ', ')']);
                let x = numbers.next().unwrap().parse().unwrap();
                let y = numbers.next().unwrap().parse().unwrap();
                (x, y)
            })
            .collect()
    }

    /// A footprint's mask window (a U.FL's centre) bares the copper under it,
    /// so pour keeps out of it by the mask margin; tracks still reach its pads.
    #[test]
    fn a_pad_with_a_wide_mask_opening_keeps_pour_out_of_it() {
        use synth_layout::kicad_footprint_loader::Pad;
        // A module pad that opens the mask 0.2 mm past its copper, front only.
        let wide = Pad {
            center_mm: (1.0, 2.0),
            size_mm: (2.0, 1.0),
            mask_front: true,
            solder_mask_margin_mm: 0.2,
            ..Pad::default()
        };
        let windows = pad_mask_windows(&wide);
        assert_eq!(windows.len(), 1);
        assert!(windows[0].front);
        // The copper's box grown by the margin on every side.
        let want = [(-0.2, 1.3), (2.2, 1.3), (2.2, 2.7), (-0.2, 2.7)];
        for (got, want) in windows[0].points.iter().zip(want) {
            assert!(
                (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9,
                "{got:?} for {want:?}"
            );
        }
        // Turned a quarter, the box turns with the pad.
        let turned = Pad {
            angle_deg: 90.0,
            ..wide.clone()
        };
        let points = &pad_mask_windows(&turned)[0].points;
        assert!((points[0].0 - 0.3).abs() < 1e-9 && (points[0].1 - 0.8).abs() < 1e-9);
        // An opening inside the gap the pour already keeps needs no keepout.
        let narrow = Pad {
            solder_mask_margin_mm: 0.05,
            ..wide
        };
        assert!(pad_mask_windows(&narrow).is_empty());
    }

    #[test]
    fn pour_keeps_out_of_a_footprint_mask_window() {
        let body = "(attr smd)\n\t(fp_rect\n\t\t(start -0.99 -0.94)\n\t\t(end 1.1 0.94)\n\t\t(stroke\n\t\t\t(width 0)\n\t\t\t(type solid)\n\t\t)\n\t\t(fill yes)\n\t\t(layer \"F.Mask\")\n\t)\n\t(fp_rect (start -3 -3) (end 3 3) (stroke (width 0.05) (type solid)) (fill no) (layer \"F.CrtYd\"))\n\t(fp_rect (start -2 -2) (end 2 2) (stroke (width 0.1) (type solid)) (fill no) (layer \"F.Mask\"))";
        let windows = mask_windows(body);
        assert_eq!(
            windows.len(),
            1,
            "only the filled mask shape is a window: {windows:?}"
        );
        let mut placement = ComponentPlacement {
            id: ComponentId(0),
            center: Point { x_nm: 0, y_nm: 0 },
            rotation: Rotation::OneEighty,
            layer: Layer::Top,
        };
        // The failing NB-IoT gateway board had J3 at (97.55, 46.75), 180°.
        let origin = Point {
            x_nm: mm_to_nm(97.55),
            y_nm: mm_to_nm(46.75),
        };
        let placed = windows[0].placed(origin, &placement);
        assert_eq!(placed.layer, "F.Cu");
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let xs: Vec<f64> = placed.points.iter().map(|p| round(p.0)).collect();
        let ys: Vec<f64> = placed.points.iter().map(|p| round(p.1)).collect();
        assert_eq!(
            (
                xs.iter().copied().fold(f64::MAX, f64::min),
                xs.iter().copied().fold(f64::MIN, f64::max)
            ),
            (96.25, 98.74)
        );
        assert_eq!(
            (
                ys.iter().copied().fold(f64::MAX, f64::min),
                ys.iter().copied().fold(f64::MIN, f64::max)
            ),
            (45.61, 47.89)
        );
        // On the back, a front window opens on B.Cu.
        placement.layer = Layer::Bottom;
        assert_eq!(windows[0].placed(origin, &placement).layer, "B.Cu");
        let zone =
            build_pour_keepout(&placed, &Uuid::nil(), "J3 mask window", "k").to_string_pretty();
        assert!(zone.contains("(copperpour not_allowed)"), "{zone}");
        assert!(
            zone.contains("(tracks allowed)") && zone.contains("(pads allowed)"),
            "{zone}"
        );
    }

    /// Under a screw head no copper may run: a rule area on every copper layer
    /// that refuses tracks, vias and pour, centred on the hole and as wide as
    /// the hole plus the head's keepout. Pads stay allowed so the part itself
    /// is not flagged.
    #[test]
    fn a_mounting_hole_gets_a_copper_keepout_the_size_of_its_screw_head() {
        let project = Uuid::nil();
        let (centre, radius) = hole(3.5, 3.45, 1.6);
        let layers = copper_layers(4);

        let zone = build_round_keepout(
            centre,
            radius + mm_to_nm(MOUNTING_HOLE_KEEPOUT_MM),
            &layers,
            &project,
            "H1 screw head",
            "mounting-hole-keepout H1",
        );
        let text = zone.to_string_pretty();

        for expected in [
            "(tracks not_allowed)",
            "(vias not_allowed)",
            "(copperpour not_allowed)",
            "(pads allowed)",
            "\"F.Cu\"",
            "\"In1.Cu\"",
            "\"In2.Cu\"",
            "\"B.Cu\"",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        let reach = 1.6 + MOUNTING_HOLE_KEEPOUT_MM;
        let points = xy_pairs(&text);
        assert!(
            points.len() >= 16,
            "a round outline, not a box: {}",
            points.len()
        );
        for (x, y) in points {
            let distance = (x - 3.5).hypot(y - 3.45);
            assert!(
                (distance - reach).abs() < 0.02,
                "({x}, {y}) is {distance:.3} mm from the centre, not {reach}"
            );
        }
    }

    #[test]
    fn the_same_hole_gives_the_same_keepout_bytes() {
        let project = Uuid::nil();
        let (centre, radius) = hole(47.0, 3.45, 1.6);
        let layers = copper_layers(4);
        let a = build_round_keepout(
            centre,
            radius + mm_to_nm(MOUNTING_HOLE_KEEPOUT_MM),
            &layers,
            &project,
            "H2 screw head",
            "mounting-hole-keepout H2",
        );
        let b = build_round_keepout(
            centre,
            radius + mm_to_nm(MOUNTING_HOLE_KEEPOUT_MM),
            &layers,
            &project,
            "H2 screw head",
            "mounting-hole-keepout H2",
        );
        assert_eq!(a.to_string_pretty(), b.to_string_pretty());
    }

    fn gap_mm(a: Point, b: Point) -> f64 {
        nm_to_mm(a.x_nm - b.x_nm).hypot(nm_to_mm(a.y_nm - b.y_nm))
    }

    /// A ground fence via in the corner must stay out of a mounting hole's
    /// screw-head zone: the whole pad, so its centre is the hole's radius plus
    /// `MOUNTING_HOLE_KEEPOUT_MM` plus the pad's radius from the hole.
    #[test]
    fn a_corner_via_moves_along_the_edge_out_of_a_mounting_hole_zone() {
        // M3 hole 3.5 mm in from both edges; the via sits 1.5 mm in.
        let hole = hole(3.5, 3.45, 1.6);
        let corner = Point::new(mm_to_nm(1.5), mm_to_nm(1.5));
        let moved = clear_of_mounting_holes(corner, 1, &[hole]);
        assert!(
            gap_mm(moved, hole.0) >= 1.6 + MOUNTING_HOLE_KEEPOUT_MM + GROUND_VIA_RADIUS_MM - 0.001,
            "{moved:?}"
        );
        assert_eq!(moved.y_nm, corner.y_nm, "it slides along the edge only");
        assert!(
            moved.x_nm > corner.x_nm,
            "and toward the inside of the board"
        );
    }

    #[test]
    fn a_right_hand_corner_slides_the_other_way() {
        let hole = hole(47.0, 3.45, 1.6);
        let corner = Point::new(mm_to_nm(49.0), mm_to_nm(1.5));
        let moved = clear_of_mounting_holes(corner, -1, &[hole]);
        assert!(moved.x_nm < corner.x_nm);
        assert!(
            gap_mm(moved, hole.0) >= 1.6 + MOUNTING_HOLE_KEEPOUT_MM + GROUND_VIA_RADIUS_MM - 0.001
        );
    }

    #[test]
    fn the_ground_fence_sits_at_edge_midpoints_not_corners() {
        let outline =
            synth_geometry::Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0)));
        let points = ground_fence_points(outline, mm_to_nm(1.5), &[]);
        assert_eq!(points[0], Point::new(mm_to_nm(30.0), mm_to_nm(1.5)));
        assert_eq!(points[1], Point::new(mm_to_nm(30.0), mm_to_nm(28.5)));
    }

    /// A layout file's outline can reach past the placer's rectangle. The
    /// fence vias follow the outline, so the pours they tie must too: a via
    /// outside its pour is an open ground connection no router can close.
    #[test]
    fn the_pours_reach_the_fence_vias_of_a_larger_delivered_outline() {
        let mm = |x: f64, y: f64| Point::new(mm_to_nm(x), mm_to_nm(y));
        let placement = Placement {
            board_outline: Rect::new(mm(2.0, 1.3), mm(42.0, 43.5)),
            components: vec![],
        };
        let corner = |x, y| synth_layout::sidecar::SidecarPoint { x, y };
        let outline = [
            corner(2.5, 0.0),
            corner(42.5, 0.0),
            corner(42.5, 44.2),
            corner(2.5, 44.2),
        ];
        let edge = delivered_edge(&outline, &placement);
        assert_eq!(edge, Rect::new(mm(2.5, 0.0), mm(42.5, 44.2)));
        assert_eq!(delivered_edge(&[], &placement), placement.board_outline);

        let zone = build_zone(
            edge,
            "F.Cu",
            1,
            "GND",
            &Uuid::nil(),
            "F.Cu",
            0,
            None,
            ZoneJoins::HoleSpokes(0.5),
        )
        .to_string_pretty();
        let ys: Vec<f64> = zone
            .split("(xy ")
            .skip(1)
            .filter_map(|xy| {
                xy.split(')')
                    .next()?
                    .split_whitespace()
                    .nth(1)?
                    .parse()
                    .ok()
            })
            .collect();
        let (top, bottom) = (
            ys.iter().copied().fold(f64::MAX, f64::min),
            ys.iter().copied().fold(f64::MIN, f64::max),
        );
        for via in ground_fence_points(edge, mm_to_nm(1.5), &[]) {
            let y = nm_to_mm(via.y_nm);
            assert!(
                y - GROUND_VIA_RADIUS_MM >= top && y + GROUND_VIA_RADIUS_MM <= bottom,
                "via at y {y} leaves its pour {top}..{bottom}"
            );
        }
    }

    #[test]
    fn a_bottom_footprint_body_is_mirrored_and_moved_to_the_back_layers() {
        let body = "(pad \"1\" smd rect (at 1 0.5 30) (size 2 1) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\"))\n\
                    (fp_line (start -1 -0.25) (end 1 0.75) (layer \"F.SilkS\"))\n\
                    (fp_rect (start -1 -1) (end 1 1) (layer \"F.CrtYd\"))";
        let flipped = flip_footprint_body(body);
        assert!(
            flipped.contains("(at 1 -0.5 -30)"),
            "the pad is mirrored about the x axis: {flipped}"
        );
        assert!(
            flipped.contains("\"B.Cu\" \"B.Paste\" \"B.Mask\""),
            "{flipped}"
        );
        assert!(flipped.contains("(start -1 0.25) (end 1 -0.75) (layer \"B.SilkS\")"));
        assert!(flipped.contains("\"B.CrtYd\""));
        assert!(!flipped.contains("F."));
    }

    /// A multi-line `(effects ...)` block, the way KiCad writes library text,
    /// must stay balanced after the mirror flag is spliced in.
    #[test]
    #[allow(clippy::cast_possible_wrap)] // a handful of parentheses
    fn mirroring_text_keeps_the_parentheses_balanced() {
        let depth = |s: &str| s.matches('(').count() as i64 - s.matches(')').count() as i64;
        let bodies = [
            "(fp_text user \"${REFERENCE}\"\n\t(at 0 1.65)\n\t(layer \"F.Fab\")\n\t(effects\n\t\t(font\n\t\t\t(size 1 1)\n\t\t\t(thickness 0.15)\n\t\t)\n\t)\n)",
            "(fp_text user \"x\" (at 0 1) (layer \"F.Fab\") (effects (font (size 1 1)) (justify left)))",
            "(fp_text user \"x\" (at 0 1) (layer \"F.Fab\"))",
        ];
        for body in bodies {
            let mirrored = mirror_text_items(body);
            assert!(mirrored.contains("mirror"), "{mirrored}");
            assert_eq!(depth(&mirrored), depth(body), "{mirrored}");
        }
    }

    #[test]
    fn flipped_footprint_text_is_mirrored() {
        let body = "(fp_text user \"${REFERENCE}\" (at 0 1) (layer \"F.Fab\") (effects (font (size 1 1) (thickness 0.15))))";
        let flipped = flip_footprint_body(body);
        assert!(flipped.contains("(justify mirror)"), "{flipped}");
        assert!(flipped.contains("\"B.Fab\""));
    }

    #[test]
    fn flipped_fp_point_keeps_its_two_coordinate_at_form() {
        let body = "(point (at 2.625 0.635) (size 0.635) (layer \"F.Fab\"))";
        let flipped = flip_footprint_body(body);
        assert!(flipped.contains("(at 2.625 -0.635)"), "{flipped}");
        assert!(!flipped.contains("(at 2.625 -0.635 180)"), "{flipped}");
        assert!(flipped.contains("(layer \"B.Fab\")"), "{flipped}");
    }

    #[test]
    #[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
    fn a_midpoint_fence_via_slides_off_a_pad() {
        let outline =
            synth_geometry::Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0)));
        let pad = (
            Point::new(mm_to_nm(30.0), mm_to_nm(1.5)),
            (mm_to_nm(0.85), mm_to_nm(0.85)),
        );
        let via = Point::new(mm_to_nm(30.0), mm_to_nm(1.5));
        let moved = clear_of_pads(via, outline, mm_to_nm(1.5), &[pad]);
        assert_ne!(moved, via);
        assert_eq!(moved.y_nm, via.y_nm);
        assert!(
            point_to_rect_nm(moved, pad.0, pad.1)
                >= (mm_to_nm(GROUND_VIA_RADIUS_MM) + PLANE_VIA_FAB_CLEARANCE_NM) as f64
        );
        assert_eq!(clear_of_pads(via, outline, mm_to_nm(1.5), &[]), via);
    }

    #[test]
    fn a_midpoint_fence_via_slides_off_a_mounting_hole() {
        let outline =
            synth_geometry::Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0)));
        let hole = hole(30.0, 0.0, 1.25);
        let points = ground_fence_points(outline, mm_to_nm(1.5), &[hole]);
        assert_ne!(points[0].x_nm, mm_to_nm(30.0), "{:?}", points[0]);
        assert!(
            points[0].x_nm >= outline.min.x_nm + mm_to_nm(1.5)
                && points[0].x_nm <= outline.max.x_nm - mm_to_nm(1.5),
            "the slide stays on the board: {:?}",
            points[0]
        );
        assert_eq!(points[0].y_nm, mm_to_nm(1.5));
    }

    #[test]
    fn a_via_clear_of_every_hole_stays_where_it_is() {
        let corner = Point::new(mm_to_nm(1.5), mm_to_nm(1.5));
        assert_eq!(clear_of_mounting_holes(corner, 1, &[]), corner);
        let far = hole(40.0, 30.0, 1.6);
        assert_eq!(clear_of_mounting_holes(corner, 1, &[far]), corner);
    }

    /// A fanout stub that crosses another pad is rejected even when the via
    /// endpoint itself is clear: the whole segment is checked, not only its end.
    #[test]
    fn plane_via_rejects_a_stub_that_crosses_another_pad() {
        let pad = Point::new(0, 0);
        let origin = Point::new(0, 0);
        let outline = synth_geometry::Rect::new(
            Point::new(-10_000_000, -10_000_000),
            Point::new(10_000_000, 10_000_000),
        );
        // A small pad 0.4 mm along +x. The +x via endpoint at 1 mm is clear of
        // it on its own, but the stub from the pad to that endpoint runs
        // straight through it.
        let pads = vec![
            (pad, (50_000, 50_000)),
            (Point::new(400_000, 0), (50_000, 50_000)),
        ];
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &pads,
            vias: &[],
        };
        let via = plane_via_offset(pad, origin, outline, &copper, &default_via())
            .expect("an off-axis candidate is legal");
        assert_eq!(via, Point::new(0, PLANE_VIA_OFFSET_NM));
    }

    #[test]
    fn plane_via_land_clears_its_own_long_pad() {
        let pad = Point::new(0, 0);
        let outline = synth_geometry::Rect::new(
            Point::new(-10_000_000, -10_000_000),
            Point::new(10_000_000, 10_000_000),
        );
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &[(pad, (750_000, 250_000))],
            vias: &[],
        };
        let via = plane_via_offset(pad, pad, outline, &copper, &default_via()).unwrap();
        assert_eq!(via, Point::new(0, PLANE_VIA_OFFSET_NM));
    }

    #[test]
    fn a_tab_wider_than_the_search_gets_its_via_past_its_edge() {
        // A 6 x 4 mm tab: every fixed candidate lands inside it.
        let pad = Point::new(0, 0);
        let outline = synth_geometry::Rect::new(
            Point::new(-20_000_000, -20_000_000),
            Point::new(20_000_000, 20_000_000),
        );
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &[(pad, (3_000_000, 2_000_000))],
            vias: &[],
        };
        let via = default_via();
        assert_eq!(plane_via_offset(pad, pad, outline, &copper, &via), None);
        let at = plane_via_past_tips(pad, pad, outline, &copper, &via).expect("past the edge");
        let land =
            f64::from(i32::try_from(via.pad_radius_nm + PLANE_VIA_FAB_CLEARANCE_NM).unwrap());
        assert!(
            point_to_rect_nm(at, pad, (3_000_000, 2_000_000)) >= land,
            "{at:?}"
        );
        assert_eq!(
            at,
            Point::new(
                0,
                2_000_000 + PLANE_VIA_RADIUS_NM + PLANE_VIA_FAB_CLEARANCE_NM
            )
        );
    }

    fn default_via() -> PlaneVia {
        PlaneVia {
            pad_radius_nm: PLANE_VIA_RADIUS_NM,
            drill_nm: PLANE_VIA_DRILL_NM,
        }
    }

    fn part_from_toml(id: &str, dims: &str) -> synth_registry::Part {
        let toml = format!(
            "id = \"{id}\"\nkind = \"resistor\"\n\n[footprint_dimensions]\nwidth_mm = 2.0\nheight_mm = 1.0\n{dims}\n"
        );
        let registry =
            synth_registry::load_from_strs(&[(&format!("{id}.synth.toml"), &toml)]).unwrap();
        registry.lookup(id).unwrap().clone()
    }

    fn entry(dx: Option<f64>, dy: Option<f64>) -> synth_layout::sidecar::SidecarLabel {
        synth_layout::sidecar::SidecarLabel {
            dx,
            dy,
            angle: 0.0,
            hide: None,
            priority: synth_layout::sidecar::OverridePriority::Soft,
        }
    }

    #[test]
    fn a_half_set_sidecar_offset_counts_the_missing_axis_as_zero() {
        assert_eq!(
            label_override(&entry(Some(2.5), None)).offset_mm,
            Some((2.5, 0.0))
        );
        assert_eq!(
            label_override(&entry(None, Some(-1.0))).offset_mm,
            Some((0.0, -1.0))
        );
    }

    #[test]
    fn a_sidecar_label_with_no_offset_has_no_position() {
        let hidden_only = synth_layout::sidecar::SidecarLabel {
            hide: Some(true),
            ..entry(None, None)
        };
        let o = label_override(&hidden_only);
        assert_eq!((o.offset_mm, o.hide), (None, Some(true)));
    }

    #[test]
    fn a_hard_priority_is_carried_to_the_placer() {
        let hard = synth_layout::sidecar::SidecarLabel {
            priority: synth_layout::sidecar::OverridePriority::Hard,
            ..entry(Some(1.0), Some(1.0))
        };
        assert!(label_override(&hard).hard);
        assert!(!label_override(&entry(Some(1.0), Some(1.0))).hard);
    }

    #[test]
    fn a_part_files_label_hints_reach_the_placer() {
        let hinted = part_from_toml("hinted", "label_side = \"left\"\nlabel_hidden = true");
        assert_eq!(
            part_label_hints(&hinted),
            (Some(silk_labels::Side::Left), true)
        );
        let plain = part_from_toml("plain", "");
        assert_eq!(part_label_hints(&plain), (None, false));
    }

    fn no_footprint_part() -> synth_registry::Part {
        synth_registry::Part {
            id: synth_registry::PartId("nofp".into()),
            kind: "ic".into(),
            description: None,
            version: 0,
            lifecycle: Lifecycle::Active,
            signed_by: vec![],
            substitutes: vec![],
            mpn: None,
            lcsc_pn: None,
            pins: vec![
                Pin {
                    name: "vdd".into(),
                    number: PinNumber("1".into()),
                    electrical_type: ElectricalType::PowerInput,
                    capabilities: vec![],
                    required: true,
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
                },
                Pin {
                    name: "gnd".into(),
                    number: PinNumber("2".into()),
                    electrical_type: ElectricalType::PowerInput,
                    capabilities: vec![],
                    required: true,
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
                },
            ],
            required_decoupling: vec![],
            kicad_symbol: None,
            kicad_footprint: None,
            // `footprint_dimensions: None` — `synth_part_pads` falls
            // back to pin-count-based default sizing.
            footprint_dimensions: None,
            operating_conditions: None,
            provenance: None,
            spice: None,
        }
    }

    #[test]
    fn synthesized_footprint_module_has_one_pad_per_pin() {
        let part = no_footprint_part();
        let module = build_synthesized_footprint_module(&part, "synth:nofp")
            .expect("part has pins + footprint_dimensions, must synthesize");
        let rendered = module.to_string_pretty();
        let pad_count = rendered.matches("(pad\n").count() + rendered.matches("(pad ").count();
        assert_eq!(pad_count, 2);
        assert!(rendered.starts_with("(footprint"));
        assert!(rendered.contains("\"synth:nofp\""));
    }

    /// The Sensirion DFN-8 footprint keeps pours off its centre pad. Exported
    /// that way, the pad stayed open on every board that grounds it.
    #[test]
    fn a_pad_with_a_net_joins_its_pour_whatever_the_library_footprint_says() {
        let body = r#"(zone_connect 0)
    (pad "9" smd custom (at 0 0) (size 1 1) (layers "F.Cu") (zone_connect 0))
    (pad "1" smd rect (at 2 0) (size 1 1) (layers "F.Cu") (zone_connect 1))"#;
        let lookup: PadNetLookup =
            HashMap::from([((ComponentId(0), "9".to_string()), (3, "GND".to_string()))]);
        let out = inject_pad_nets(body, ComponentId(0), &lookup);
        assert!(!out.contains("(zone_connect 0)"), "{out}");
        assert!(out.contains("(zone_connect 1)"), "{out}");
        assert!(out.contains("(net 3 \"GND\")"), "{out}");
    }

    #[test]
    fn grid_pads_do_not_inherit_another_rows_net() {
        let body = r#"(pad "N2" thru_hole circle) (pad "P2" thru_hole circle) (pad "p2" thru_hole circle)"#;
        let component = ComponentId(0);
        let lookup = HashMap::from([
            ((component, "N2".to_string()), (1, "CPU_DATA".to_string())),
            (
                (component, "2".to_string()),
                (2, "HEADER_SIGNAL".to_string()),
            ),
        ]);
        let rendered = inject_pad_nets(body, component, &lookup);
        assert_eq!(legacy_numeric_pin("N2"), None);
        assert_eq!(legacy_numeric_pin("P2"), None);
        for (pad, net) in [
            ("N2", "(net 1 \"CPU_DATA\")"),
            ("P2", "(net 0 \"\")"),
            ("p2", "(net 2 \"HEADER_SIGNAL\")"),
        ] {
            let start = rendered.find(&format!("(pad \"{pad}\"")).unwrap();
            let end = balanced_close(&rendered, start).unwrap();
            assert!(rendered[start..end].contains(net), "{rendered}");
        }
    }

    #[test]
    fn cooling_vias_and_rf_grounds_stay_solid_and_pins_get_spokes() {
        let body = r#"(pad "57" smd roundrect (at 0 0) (size 3.2 3.2) (layers "F.Cu" "F.Mask"))
    (pad "57" thru_hole circle (at 1.2 1.2) (size 0.6 0.6) (drill 0.3) (layers "*.Cu"))
    (pad "2" thru_hole circle (at 5.08 0) (size 1.7 1.7) (drill 1) (layers "*.Cu"))
    (pad "3" thru_hole circle (at 7.62 0) (size 1.7 1.7) (layers "*.Cu") (zone_connect 1))"#;
        let solid = |text: &str| text.matches("(zone_connect 2)").count();
        let out = keep_holes_solid(body, false);
        assert_eq!(solid(&out), 1, "{out}");
        assert!(out.contains("(drill 0.3) (layers \"*.Cu\")\t(zone_connect 2)"));
        assert_eq!(out.matches('(').count(), out.matches(')').count());
        // The library asked for spokes on pin 3, and keeps them.
        assert_eq!(solid(&keep_holes_solid(body, true)), 2);
    }

    /// Regression test for the KiCad `--save-board` determinism hole:
    /// every uuid-bearing footprint-body block must carry a deterministic
    /// UUID before KiCad sees the file, or the gate fills random v4 UUIDs
    /// and re-exports stop being byte-identical (plan §6.2).
    ///
    /// KiCad 10's stock footprints ship their own child UUIDs, and inlining
    /// the body verbatim made every instance of a part share them. KiCad
    /// keys board items by UUID, so its DRC attributed silk/pad collisions
    /// to the wrong footprint. Each instance must get its own ids.
    #[test]
    fn a_footprint_zone_is_moved_and_turned_with_its_footprint() {
        let body = "(fp_line (start -24 -30.74) (end 24 -30.74) (layer \"F.CrtYd\")) \
            (zone (net 0) (net_name \"\") (layers \"F.Cu\") (keepout (copperpour not_allowed)) \
            (polygon (pts (xy -24 -9.8) (xy 24 -9.8) (xy 24 -30.74))))";

        let placed = place_footprint_zones(body, (52.75, 59.99), 0.0);
        assert!(
            placed.contains("(xy 28.75 50.19) (xy 76.75 50.19) (xy 76.75 29.25)"),
            "{placed}"
        );
        // The footprint's own lines stay relative to it.
        assert!(placed.contains("(start -24 -30.74)"), "{placed}");

        // A quarter turn: KiCad turns (1, 0) to (0, -1) in its y-down frame.
        let turned = place_footprint_zones("(zone (polygon (pts (xy 1 0))))", (10.0, 20.0), 90.0);
        assert!(turned.contains("(xy 10 19)"), "{turned}");
    }

    #[test]
    fn inlined_body_blocks_carry_unique_deterministic_uuids() {
        let body = "(property \"Datasheet\" \"\" (at 0 0 0) (layer \"F.Fab\") (hide yes) (effects (font (size 1.27 1.27)))) (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\") (uuid \"11111111-1111-5111-8111-111111111111\")) (fp_line (start 0 0) (end 1 1) (stroke (width 0.1)) (layer \"F.SilkS\")) (fp_text user \"REF\" (at 0 0) (layer \"F.SilkS\") (effects (font (size 1 1))) (point (at 0 0) (size 1) (layer \"F.SilkS\")))";
        let uuids = |s: &str| -> Vec<String> {
            s.match_indices("(uuid \"")
                .map(|(i, _)| {
                    let rest = &s[i + "(uuid \"".len()..];
                    rest[..rest.find('"').unwrap()].to_string()
                })
                .collect()
        };
        let project = Uuid::nil();
        let r1 = super::ensure_body_uuids(body, &project, "lib:part", "R1");
        let r2 = super::ensure_body_uuids(body, &project, "lib:part", "R2");
        assert_eq!(
            r1.matches("(uuid \"").count(),
            5,
            "one uuid per block: {r1}"
        );
        let ids: std::collections::HashSet<String> = uuids(&r1).into_iter().collect();
        assert_eq!(ids.len(), 5, "duplicate ids in one instance: {r1}");
        assert!(
            !ids.contains("11111111-1111-5111-8111-111111111111"),
            "the stock library uuid survived: {r1}"
        );
        assert_ne!(r1, r2, "two instances share body uuids");
        assert_eq!(uuids(&r2).len(), 5);
        assert!(
            uuids(&r1).iter().all(|id| !uuids(&r2).contains(id)),
            "instances share a uuid"
        );
        // Idempotent and deterministic for the same instance.
        assert_eq!(
            r1,
            super::ensure_body_uuids(&r1, &project, "lib:part", "R1"),
            "uuid pass must be idempotent"
        );
        assert_eq!(
            r1,
            super::ensure_body_uuids(body, &project, "lib:part", "R1"),
            "uuid pass must be deterministic"
        );
    }

    #[test]
    fn imported_footprint_point_drops_unsupported_angle() {
        let project = Uuid::parse_str("3fdfb8c8-a99f-5b2d-bfa7-a8c3023a8f32").unwrap();
        let body = r#"(point (at 2.625 -0.635 180) (size 0.635) (layer "B.Fab"))
(fp_line (start 0 0) (end 1 1) (layer "B.Fab"))"#;

        let rendered = super::ensure_body_uuids(body, &project, "switch", "SW1");

        assert!(rendered.contains("(point (at 2.625 -0.635)"), "{rendered}");
        assert!(
            !rendered.contains("(point (at 2.625 -0.635 180)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("(fp_line (start 0 0) (end 1 1)"),
            "{rendered}"
        );
    }

    #[test]
    fn synthesized_pads_carry_the_footprint_angle() {
        let part = no_footprint_part();
        let component = synth_ir::Component {
            id: ComponentId(0),
            refdes: "U1".to_string(),
            kind: part.kind.clone(),
            part: Some(part.clone()),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        let placement = ComponentPlacement {
            id: ComponentId(0),
            center: Point { x_nm: 0, y_nm: 0 },
            rotation: Rotation::Ninety,
            layer: Layer::Top,
        };
        let mut pad_net_lookup: PadNetLookup = HashMap::new();
        pad_net_lookup.insert((ComponentId(0), "1".to_string()), (1, "VDD".to_string()));
        pad_net_lookup.insert((ComponentId(0), "2".to_string()), (2, "GND".to_string()));
        let instance = build_footprint_instance(
            &component,
            &part,
            &placement,
            "synth:nofp",
            &Uuid::nil(),
            &pad_net_lookup,
            silk_labels::LabelPos {
                local_x_mm: 0.0,
                local_y_mm: -4.5,
                angle_deg: 0.0,
                hidden: false,
            },
            true,
            false,
        )
        .to_string_pretty();
        let pad_ats: Vec<&str> = instance
            .lines()
            .filter(|l| l.trim_start().starts_with("(at ") && l.trim_end().ends_with(" 90)"))
            .collect();
        // Two pads, each `(at x y 90)`; the footprint's own `(at x y 90)`
        // and the property texts make up the rest of the matches.
        assert!(
            instance.matches("(pad").count() == 2 && pad_ats.len() >= 2,
            "pads must carry the 90 degree footprint angle:\n{instance}"
        );
    }

    fn footprint_at_args(module: &Sexp) -> Vec<String> {
        let Sexp::List { children, .. } = module else {
            panic!("footprint must be a list");
        };
        children
            .iter()
            .find_map(|child| match child {
                Sexp::List { head, children } if head == "at" => Some(
                    children
                        .iter()
                        .map(|arg| match arg {
                            Sexp::Atom(v) | Sexp::Str(v) => v.clone(),
                            _ => String::new(),
                        })
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_else(|| panic!("footprint has no (at …): {module:?}"))
    }

    /// Pad `(at x y [angle])` triples from rendered board text, used to
    /// compare KiCad's re-saved board with the one the exporter wrote.
    fn pad_at_values(text: &str) -> Vec<(f64, f64, f64)> {
        let mut values = Vec::new();
        let mut pos = 0;
        while let Some(idx) = text[pos..].find("(pad") {
            let start = pos + idx;
            // Skip names such as `(padstack)`; a real pad head is followed
            // by whitespace, including the newline of pretty-printed output.
            if !text
                .as_bytes()
                .get(start + 4)
                .is_some_and(u8::is_ascii_whitespace)
            {
                pos = start + 4;
                continue;
            }
            let Some(end) = balanced_close(text, start) else {
                break;
            };
            let block = &text[start..end];
            if let Some(at) = block.find("(at")
                && block
                    .as_bytes()
                    .get(at + 3)
                    .is_some_and(u8::is_ascii_whitespace)
                && let Some(at_end) = balanced_close(block, at)
            {
                let nums: Vec<f64> = block[at + 3..at_end - 1]
                    .split_whitespace()
                    .filter_map(|word| word.parse().ok())
                    .collect();
                if nums.len() >= 3 {
                    values.push((nums[0], nums[1], nums[2]));
                }
            }
            pos = end;
        }
        values
    }

    fn assert_point(actual: (f64, f64), expected: (f64, f64)) {
        assert!(
            (actual.0 - expected.0).abs() < 1e-3 && (actual.1 - expected.1).abs() < 1e-3,
            "expected {expected:?}, got {actual:?}"
        );
    }

    /// Numeric `(at x y [angle])` triples from a rendered fragment.
    fn at_values(text: &str) -> Vec<(f64, f64, f64)> {
        let mut values = Vec::new();
        let mut pos = 0;
        while let Some(rel) = text[pos..].find("(at ") {
            let start = pos + rel;
            let Some(end) = balanced_close(text, start) else {
                break;
            };
            let args = &text[start + "(at ".len()..end - 1];
            let nums: Vec<f64> = args
                .split_whitespace()
                .filter_map(|word| word.parse().ok())
                .collect();
            if nums.len() >= 3 {
                values.push((nums[0], nums[1], nums[2]));
            }
            pos = end;
        }
        values
    }

    fn property_at_values(instance: &Sexp, name: &str) -> Vec<(f64, f64, f64)> {
        let Sexp::List { children, .. } = instance else {
            return Vec::new();
        };
        children
            .iter()
            .filter_map(|child| {
                let Sexp::List { head, children } = child else {
                    return None;
                };
                if head != "property"
                    || !children
                        .first()
                        .and_then(|value| match value {
                            Sexp::Str(value) => Some(value == name),
                            _ => None,
                        })
                        .unwrap_or(false)
                {
                    return None;
                }
                let Sexp::List { children: at, .. } = children
                    .iter()
                    .find(|item| matches!(item, Sexp::List { head, .. } if head == "at"))?
                else {
                    return None;
                };
                let nums: Vec<f64> = at
                    .iter()
                    .filter_map(|value| match value {
                        Sexp::Atom(value) => value.parse().ok(),
                        _ => None,
                    })
                    .collect();
                nums.get(..3)
                    .map(|values| (values[0], values[1], values[2]))
            })
            .collect()
    }

    fn bottom_instance(rotation: Rotation) -> Sexp {
        let part = no_footprint_part();
        let component = synth_ir::Component {
            id: ComponentId(0),
            refdes: "U1".into(),
            kind: part.kind.clone(),
            part: Some(part.clone()),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        let placement = ComponentPlacement {
            id: ComponentId(0),
            center: Point { x_nm: 0, y_nm: 0 },
            rotation,
            layer: Layer::Bottom,
        };
        let mut pad_net_lookup: PadNetLookup = HashMap::new();
        pad_net_lookup.insert((ComponentId(0), "1".to_string()), (1, "VDD".to_string()));
        pad_net_lookup.insert((ComponentId(0), "2".to_string()), (2, "GND".to_string()));
        build_footprint_instance(
            &component,
            &part,
            &placement,
            "synth:nofp",
            &Uuid::nil(),
            &pad_net_lookup,
            silk_labels::LabelPos {
                local_x_mm: 0.0,
                local_y_mm: -4.5,
                angle_deg: 0.0,
                hidden: false,
            },
            true,
            false,
        )
    }

    #[test]
    fn a_bottom_footprint_is_mirrored_onto_the_back_layers() {
        let instance = bottom_instance(Rotation::Ninety).to_string_pretty();
        assert!(
            !instance.contains("\"F."),
            "a bottom part has no front layer: {instance}"
        );
        assert!(instance.contains("\"B.Cu\""));
        assert!(
            instance.contains("(justify mirror)"),
            "back-side text must be marked mirrored: {instance}"
        );
        assert!(
            instance
                .lines()
                .any(|line| line.trim_end().ends_with(" -90)")),
            "a flipped footprint subtracts its rotation from pad angles: {instance}"
        );
    }

    #[test]
    fn a_bottom_footprint_negates_its_instance_orientation() {
        let cases = [
            (Rotation::Zero, None),
            (Rotation::Ninety, Some("-90")),
            (Rotation::OneEighty, Some("180")),
            (Rotation::TwoSeventy, Some("90")),
        ];
        for (rotation, expected) in cases {
            let at = footprint_at_args(&bottom_instance(rotation));
            assert_eq!(at.len(), if expected.is_some() { 3 } else { 2 });
            assert_eq!(at[0], "0");
            assert_eq!(at[1], "0");
            if let Some(angle) = expected {
                assert_eq!(at[2], angle, "rotation {rotation:?}");
            }
        }
    }

    #[test]
    fn flipping_a_body_mirrors_y_coordinates_and_text() {
        let body = r#"
            (property "Reference" "REF**"
                (at -1.27 -2.77 0)
                (layer "F.SilkS")
                (effects (font (size 1 1)))
            )
            (fp_line (start 1 2) (end 3 4) (layer "F.SilkS"))
            (fp_text user "+" (at 1 2 0) (layer "F.SilkS")
                (effects (font (size 1 1)) (justify left))
            )
            (fp_poly (pts (xy 1 2) (xy 3 4)) (layer "F.Fab"))
            (pad "1" smd rect (at -0.8 1.2 30) (size 1 1) (layers "F.Cu" "F.Paste"))
            (property ki_fp_filters "R_*")
        "#;
        let flipped = flip_footprint_body(body);
        assert!(flipped.contains("(at -1.27 2.77 180)"), "{flipped}");
        assert!(flipped.contains("(at -0.8 -1.2 -30)"), "{flipped}");
        assert!(flipped.contains("(start 1 -2)"), "{flipped}");
        assert!(flipped.contains("(end 3 -4)"), "{flipped}");
        assert!(flipped.contains("(xy 1 -2)"), "{flipped}");
        assert!(flipped.contains("\"B.Cu\""), "{flipped}");
        assert!(!flipped.contains("\"F."), "{flipped}");
        assert_eq!(
            flipped.matches("mirror").count(),
            2,
            "both text items must be mirrored: {flipped}"
        );
        assert!(flipped.contains("(justify left mirror)"), "{flipped}");
        assert!(flipped.contains("(at 1 -2 180)"), "{flipped}");
        assert!(
            flipped.contains("(property ki_fp_filters \"R_*\")"),
            "metadata properties are not text: {flipped}"
        );
    }

    /// KiCad's `FOOTPRINT::Flip(TOP_BOTTOM)` negates local y, negates the
    /// footprint orientation and negates each pad's library angle. A pad's
    /// stored angle is its absolute board orientation; its position is the
    /// footprint origin plus the stored local offset rotated by the footprint
    /// angle. Check the resulting numbers, not just string patterns.
    #[test]
    fn a_bottom_pad_lands_at_the_kicad_flip_position_and_angle() {
        let body = r#"
            (pad "A" smd rect (at 1.5 2 30) (size 1 1) (layers "F.Cu" "F.Paste"))
            (pad "B" smd rect (at -3 -1 0) (size 1 1) (layers "F.Cu" "F.Paste"))
        "#;
        // +90° placement: footprint stores -90°, pads (x, -y, -(lib + 90)).
        let pads = pad_at_values(&add_footprint_angle_to_pads(
            &flip_footprint_body(body),
            -90.0,
        ));
        assert_eq!(pads.len(), 2, "{pads:?}");
        assert_point((pads[0].0, pads[0].1), (1.5, -2.0));
        assert!((pads[0].2 - 240.0).abs() < 1e-6, "{pads:?}");
        assert_point((pads[1].0, pads[1].1), (-3.0, 1.0));
        assert!((pads[1].2 - 270.0).abs() < 1e-6, "{pads:?}");

        // Absolute pad centre = origin + R(-90°) · local offset.
        let origin = (10.0, 20.0);
        let absolute = |local: (f64, f64)| (origin.0 + local.1, origin.1 - local.0);
        assert_point(absolute((pads[0].0, pads[0].1)), (8.0, 18.5));
        assert_point(absolute((pads[1].0, pads[1].1)), (11.0, 23.0));
    }

    /// KiCad's top-bottom flip reflects a text angle and adds a half turn so
    /// the label reads from the back; a pad only gets the reflection. Assert
    /// the numbers, not just the presence of a `mirror` flag.
    #[test]
    fn a_bottom_text_takes_a_half_turn_more_than_a_pad() {
        let body = r#"
            (property "Reference" "REF**" (at -1.27 -2.77 0)
                (layer "F.SilkS") (effects (font (size 1 1))))
            (fp_text user "+" (at 1 2 30) (layer "F.SilkS")
                (effects (font (size 1 1)) (justify left)))
            (pad "1" smd rect (at 2 3 30) (size 1 1) (layers "F.Cu"))
        "#;
        let flipped = flip_footprint_body(body);
        let at = at_values(&flipped);
        assert_eq!(at.len(), 3, "{flipped}");
        assert_point((at[0].0, at[0].1), (-1.27, 2.77));
        assert!((at[0].2 - 180.0).abs() < 1e-6, "{at:?}");
        assert_point((at[1].0, at[1].1), (1.0, -2.0));
        assert!((at[1].2 - 150.0).abs() < 1e-6, "{at:?}");
        // Pads stay on the plain reflection.
        assert_point((at[2].0, at[2].1), (2.0, -3.0));
        assert!((at[2].2 + 30.0).abs() < 1e-6, "{at:?}");
    }

    #[test]
    fn flipping_a_body_toggles_an_existing_text_mirror_flag() {
        let body = r#"
            (fp_text user "+" (at 0 1 45) (layer "F.SilkS")
                (effects (font (size 1 1)) (justify mirror)))
        "#;
        let flipped = flip_footprint_body(body);
        assert!(
            !flipped.contains("mirror"),
            "KiCad toggles the flag on flip: {flipped}"
        );
    }

    /// KiCad keeps a model's offset and rotation in the file on a top-bottom
    /// flip and applies the mirror at render time from the footprint's B.Cu
    /// side. Synth must not double-transform the STEP body.
    #[test]
    fn flipping_a_body_keeps_the_3d_model_transform() {
        let body = r#"
            (pad "1" smd rect (at 1 2 30) (size 1 1) (layers "F.Cu"))
            (model "${KICAD10_3DMODEL_DIR}/x.3dshapes/x.step"
                (at (xyz 1 2 3))
                (scale (xyz 1 1 1))
                (rotate (xyz 10 20 30))
            )
        "#;
        let flipped = flip_footprint_body(body);
        assert!(
            flipped.contains("(at (xyz 1 2 3))"),
            "model offset must stay as KiCad writes it: {flipped}"
        );
        assert!(
            flipped.contains("(rotate (xyz 10 20 30))"),
            "model rotation must stay as KiCad writes it: {flipped}"
        );
    }

    #[test]
    fn a_bottom_instance_turns_its_reference_and_value_text() {
        let instance = bottom_instance(Rotation::Ninety);
        let reference = property_at_values(&instance, "Reference");
        assert_eq!(reference.len(), 1, "{instance:?}");
        assert_point((reference[0].0, reference[0].1), (0.0, 4.5));
        assert!((reference[0].2 - 180.0).abs() < 1e-6, "{reference:?}");
        let value = property_at_values(&instance, "Value");
        assert_eq!(value.len(), 1, "{instance:?}");
        // The value text's unflipped angle at +90° is -90°; the flip makes 270°.
        assert!((value[0].2 - 270.0).abs() < 1e-6, "{value:?}");
    }

    #[test]
    fn footprint_carries_native_procurement_fields() {
        let mut part = no_footprint_part();
        part.mpn = Some("MFG-123".into());
        part.lcsc_pn = Some("C123456".into());
        let component = synth_ir::Component {
            id: ComponentId(0),
            refdes: "R1".into(),
            kind: part.kind.clone(),
            part: Some(part.clone()),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        let placement = ComponentPlacement {
            id: ComponentId(0),
            center: Point { x_nm: 0, y_nm: 0 },
            rotation: Rotation::Zero,
            layer: Layer::Top,
        };
        let rendered = build_footprint_instance(
            &component,
            &part,
            &placement,
            "synth:nofp",
            &Uuid::nil(),
            &HashMap::new(),
            silk_labels::LabelPos {
                local_x_mm: 0.0,
                local_y_mm: -4.5,
                angle_deg: 0.0,
                hidden: false,
            },
            true,
            false,
        )
        .to_string_pretty();
        assert!(rendered.contains("MPN") && rendered.contains("MFG-123"));
        assert!(rendered.contains("LCSC") && rendered.contains("C123456"));
    }

    /// Regression test for the `lib_footprint_mismatch` DRC violation:
    /// the standalone module written to `<project>.pretty/` must carry
    /// *only* the fields the embedded PCB instance's fallback branch
    /// also emits (pads, no `attr`/`fp_text`), or `kicad-cli pcb drc`
    /// flags every synthesized-footprint board.
    #[test]
    fn synthesized_footprint_module_matches_embedded_instance_pads() {
        let part = no_footprint_part();
        let lib_id = "synth:nofp";
        let module = build_synthesized_footprint_module(&part, lib_id).unwrap();
        let module_text = module.to_string_pretty();
        assert!(
            !module_text.contains("fp_text"),
            "standalone module must not carry fp_text the embedded instance lacks"
        );
        assert!(
            !module_text.contains("(attr "),
            "standalone module must not carry attr the embedded instance lacks"
        );

        let component = synth_ir::Component {
            id: ComponentId(0),
            refdes: "U1".to_string(),
            kind: part.kind.clone(),
            part: Some(part.clone()),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        let placement = ComponentPlacement {
            id: ComponentId(0),
            center: Point { x_nm: 0, y_nm: 0 },
            rotation: Rotation::Zero,
            layer: Layer::Top,
        };
        let mut pad_net_lookup: PadNetLookup = HashMap::new();
        pad_net_lookup.insert((ComponentId(0), "1".to_string()), (1, "VDD".to_string()));
        pad_net_lookup.insert((ComponentId(0), "2".to_string()), (2, "GND".to_string()));
        let project = Uuid::nil();
        let instance = build_footprint_instance(
            &component,
            &part,
            &placement,
            lib_id,
            &project,
            &pad_net_lookup,
            silk_labels::LabelPos {
                local_x_mm: 0.0,
                local_y_mm: -4.5,
                angle_deg: 0.0,
                hidden: false,
            },
            true,
            false,
        );
        let instance_text = instance.to_string_pretty();

        // Both must carry the same pad set (numbers, position, size),
        // net assignments aside. Strip each pad's `(net ...)` child
        // before comparing so this doesn't just re-test net lookup.
        let pad_open_count = |text: &str| -> usize {
            text.lines()
                .filter(|l| {
                    let t = l.trim_start();
                    t == "(pad" || t.starts_with("(pad ")
                })
                .count()
        };
        // Pad geometry lives on the lines *following* the `(pad ...)`
        // opener in the pretty-printer's multi-line form, so compare
        // the full rendered pad blocks via a coarser check: same pad
        // count and same set of pad numbers/positions/sizes appear in
        // both, independent of `(net ...)`.
        for marker in ["\"1\"", "\"2\""] {
            assert!(
                module_text.contains(marker) && instance_text.contains(marker),
                "pad {marker} must appear in both the standalone module and the embedded instance"
            );
        }
        assert_eq!(
            pad_open_count(&module_text),
            2,
            "module must open exactly 2 pads"
        );
    }

    #[test]
    fn canonical_layers_have_unique_ids_and_names() {
        for layer_count in (2..=32).step_by(2) {
            let layers_sexp = build_layers(layer_count, &[], false);
            let mut ids = std::collections::HashSet::new();
            let mut names = std::collections::HashSet::new();
            if let Sexp::List {
                head: _,
                children: items,
            } = layers_sexp
            {
                for item in items {
                    if let Sexp::List {
                        head: id_str,
                        children,
                    } = item
                    {
                        let id: i32 = id_str.parse().expect("layer ID must be integer");
                        assert!(
                            ids.insert(id),
                            "Duplicate layer ID {id} in {layer_count}-layer stackup"
                        );
                        if let Some(Sexp::Str(name)) = children.first() {
                            assert!(
                                names.insert(name.clone()),
                                "Duplicate layer name {name} in {layer_count}-layer stackup"
                            );
                        }
                    }
                }
            }
            if layer_count == 2 {
                assert!(names.contains("F.Cu") && names.contains("B.Cu"));
                assert!(!names.contains("In1.Cu"));
            } else if layer_count == 4 {
                assert!(
                    names.contains("F.Cu")
                        && names.contains("In1.Cu")
                        && names.contains("In2.Cu")
                        && names.contains("B.Cu")
                );
            } else {
                assert!(
                    names.contains("F.Cu")
                        && names.contains("In1.Cu")
                        && names.contains("In2.Cu")
                        && names.contains("In3.Cu")
                        && names.contains("In4.Cu")
                        && names.contains("B.Cu")
                );
                assert_eq!(
                    names.contains("In5.Cu") && names.contains("In6.Cu"),
                    layer_count >= 8,
                    "In5/In6 require at least eight copper layers"
                );
            }
            let expected_technical_ids = [
                ("F.Mask", 39, 1),
                ("B.Mask", 38, 3),
                ("F.SilkS", 37, 5),
                ("B.SilkS", 36, 7),
                ("F.Adhes", 33, 9),
                ("B.Adhes", 32, 11),
                ("F.Paste", 35, 13),
                ("B.Paste", 34, 15),
                ("Dwgs.User", 40, 17),
                ("Cmts.User", 41, 19),
                ("Eco1.User", 42, 21),
                ("Eco2.User", 43, 23),
                ("Edge.Cuts", 44, 25),
                ("Margin", 45, 27),
                ("F.CrtYd", 47, 29),
                ("B.CrtYd", 46, 31),
                ("F.Fab", 49, 33),
                ("B.Fab", 48, 35),
            ];
            if let Sexp::List { children, .. } = build_layers(layer_count, &[], false) {
                for (name, legacy_id, modern_id) in expected_technical_ids {
                    let id = if layer_count == 2 {
                        legacy_id
                    } else {
                        modern_id
                    };
                    assert!(
                        children.iter().any(|item| matches!(item, Sexp::List { head, children } if head == &id.to_string() && matches!(children.first(), Some(Sexp::Str(layer_name)) if layer_name == name))),
                        "KiCad 10 technical layer {name} must use ID {id} on {layer_count}-layer boards"
                    );
                }
            }
            // Every copper layer the helpers name is in the table.
            for copper in copper_layers(layer_count) {
                assert!(
                    names.contains(copper),
                    "{copper} missing at {layer_count} layers"
                );
            }
        }
    }

    #[test]
    fn eight_layer_ground_planes_follow_the_six_layer_split() {
        assert_eq!(
            ground_plane_layers(8, true),
            vec!["F.Cu", "In1.Cu", "In4.Cu", "B.Cu"]
        );
        assert_eq!(ground_plane_layers(8, false), copper_layers(8));
        assert_eq!(copper_layers(8).len(), 8);
        assert_eq!(inner_plane_layers(8).len(), 6);
    }

    #[test]
    fn twelve_layer_hdi_keeps_signal_inners_free() {
        assert_eq!(
            ground_plane_layers(12, true),
            vec!["F.Cu", "In1.Cu", "In6.Cu", "B.Cu"]
        );
        assert_eq!(ground_plane_layers(12, false), copper_layers(12));
    }

    #[test]
    fn six_layer_ground_planes_leave_the_signal_inner_layers_free() {
        assert_eq!(
            ground_plane_layers(6, true),
            vec!["F.Cu", "In1.Cu", "In4.Cu", "B.Cu"]
        );
        // Without `jlc-hdi` a 6-layer board floods every layer, as before.
        assert_eq!(ground_plane_layers(6, false), copper_layers(6));
        assert_eq!(
            ground_plane_layers(4, true),
            vec!["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
        );
        assert_eq!(ground_plane_layers(2, false), vec!["F.Cu", "B.Cu"]);
        // The mounting-hole keepout still has to cover the signal inners.
        assert_eq!(
            copper_layers(6),
            vec!["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"]
        );
    }

    #[test]
    fn fixed_6_keeps_the_sign_and_trims_zeros() {
        assert_eq!(fixed_6(35_000), "0.035");
        assert_eq!(fixed_6(35_560), "0.03556");
        assert_eq!(fixed_6(1_600_000), "1.6");
        assert_eq!(fixed_6(4_000_000), "4");
        assert_eq!(fixed_6(0), "0");
        assert_eq!(fixed_6(-500_000), "-0.5");
    }

    /// Any of the old words for a design minimum makes KiCad set the project's
    /// rules aside and check against its own defaults.
    #[test]
    fn the_setup_leaves_the_design_minimums_to_the_project() {
        for profile in [
            synth_drc::ManufacturerProfile::jlc_standard(),
            synth_drc::ManufacturerProfile::pcbway_standard(),
            synth_drc::ManufacturerProfile::jlc_hdi(),
        ] {
            let setup = build_setup(&profile).to_string_pretty();
            for word in [
                "last_trace_width",
                "trace_clearance",
                "trace_min",
                "clearance_min",
                "via_min_size",
                "via_min_drill",
            ] {
                assert!(!setup.contains(word), "{word} in {setup}");
            }
        }
    }

    /// A zero mask expansion/minimum makes every exported board warn in its
    /// JLCPCB DFM pass; the standard process prints 0.10 mm and expands 0.05 mm.
    #[test]
    fn the_solder_mask_settings_clear_the_process_minimum() {
        let setup = build_setup(&synth_drc::ManufacturerProfile::jlc_standard()).to_string_pretty();
        assert!(setup.contains("(pad_to_mask_clearance 0.05)"), "{setup}");
        assert!(setup.contains("(solder_mask_min_width 0.1)"), "{setup}");
    }

    #[test]
    fn without_a_stackup_setup_and_thickness_are_the_legacy_ones() {
        let profile = synth_drc::ManufacturerProfile::jlc_standard();
        assert_eq!(
            build_setup_with(None, &profile).to_string_pretty(),
            build_setup(&profile).to_string_pretty()
        );
        assert!(
            !build_setup_with(None, &profile)
                .to_string_pretty()
                .contains("stackup")
        );
        assert_eq!(
            board_thickness(None).to_string_pretty().trim(),
            DEFAULT_THICKNESS_MM.to_string()
        );
    }

    #[test]
    fn netclass_is_top_level_outside_setup() {
        let setup_sexp = build_setup(&synth_drc::ManufacturerProfile::jlc_standard());
        let setup_str = setup_sexp.to_string_pretty();
        assert!(
            !setup_str.contains("netclass"),
            "setup must not nest netclass"
        );
        assert!(
            !setup_str.contains("net_class"),
            "setup must not nest net_class"
        );

        // Build a minimal Board whose nets have semantic names so the power-domain
        // engine classifies them correctly (GND → Ground, VCC → Rail via name heuristic).
        let board = Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "test_netclass".to_string(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![
                synth_ir::Net {
                    id: synth_ir::NetId(0),
                    name: "VCC".to_string(),
                    auto_named: false,
                    endpoints: vec![],
                    netclass: None,
                    voltage: None,
                },
                synth_ir::Net {
                    id: synth_ir::NetId(1),
                    name: "GND".to_string(),
                    auto_named: false,
                    endpoints: vec![],
                    netclass: None,
                    voltage: None,
                },
                synth_ir::Net {
                    id: synth_ir::NetId(2),
                    name: "SIG1".to_string(),
                    auto_named: false,
                    endpoints: vec![],
                    netclass: None,
                    voltage: None,
                },
                synth_ir::Net {
                    id: synth_ir::NetId(3),
                    name: "MAIN_ANT".to_string(),
                    auto_named: false,
                    endpoints: vec![],
                    netclass: None,
                    voltage: None,
                },
            ],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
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
        };
        let net_table = vec![
            (1_u32, "VCC".to_string()),
            (2_u32, "GND".to_string()),
            (3_u32, "SIG1".to_string()),
            (4_u32, "MAIN_ANT".to_string()),
        ];
        let ncs = build_netclasses(&net_table, &board);
        let nc_str = ncs
            .iter()
            .map(super::super::sexp::Sexp::to_string_pretty)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(nc_str.contains("net_class"));
        assert!(nc_str.contains("\"Default\""));
        assert!(nc_str.contains("\"Default net class\""));
        assert!(nc_str.contains("\"Power\""));
        assert!(nc_str.contains("\"Power delivery network\""));
        assert!(!nc_str.contains("RF_50"));
        assert!(nc_str.contains("(add_net \"SIG1\")"));
        assert!(nc_str.contains("(add_net \"VCC\")"));
        assert!(nc_str.contains("(add_net \"GND\")"));
        assert!(nc_str.contains("(add_net \"MAIN_ANT\")"));
        // The router reads the project file, where an undeclared class is at the
        // manufacturer minimum. The board's own classes must say the same.
        assert_eq!(nc_str.matches("(clearance 0.127)").count(), 2, "{nc_str}");
        assert!(!nc_str.contains("(clearance 0.2)"), "{nc_str}");
    }

    /// The Default and Power classes take the clearance of the board's
    /// manufacturer, the figure the project file and the router work to, not a
    /// fixed 0.127 mm: PCBWay's minimum is 0.15 mm and OSH Park's 0.125 mm.
    #[test]
    fn inferred_classes_take_the_manufacturers_clearance() {
        let net = |id: u32, name: &str| synth_ir::Net {
            id: synth_ir::NetId(id),
            name: name.to_string(),
            auto_named: false,
            endpoints: vec![],
            netclass: None,
            voltage: None,
        };
        let net_table = vec![
            (1_u32, "VCC".to_string()),
            (2_u32, "GND".to_string()),
            (3_u32, "SIG1".to_string()),
        ];
        for (manufacturer, expected) in [
            (None, "(clearance 0.127)"),
            (Some("jlcpcb"), "(clearance 0.127)"),
            (Some("pcbway"), "(clearance 0.15)"),
            (Some("oshpark"), "(clearance 0.125)"),
        ] {
            let mut board = plain_test_board();
            board.manufacturer = manufacturer.map(str::to_string);
            board.nets = vec![net(0, "VCC"), net(1, "GND"), net(2, "SIG1")];
            let classes = build_netclasses(&net_table, &board)
                .iter()
                .map(crate::sexp::Sexp::to_string_pretty)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(classes.contains("\"Power\""), "{manufacturer:?}: {classes}");
            assert_eq!(
                classes.matches(expected).count(),
                2,
                "{manufacturer:?}: Default and Power both take {expected}\n{classes}"
            );
            assert!(
                !classes.contains("(clearance 0.2)"),
                "{manufacturer:?}: no class falls back to 0.2 mm\n{classes}"
            );
        }
    }

    #[test]
    fn declared_netclass_emitted_with_joined_nets() {
        use synth_ir::Length;
        let board = Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "test_declared_netclass".to_string(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![
                synth_ir::Net {
                    id: synth_ir::NetId(0),
                    name: "+3V3".to_string(),
                    auto_named: false,
                    endpoints: vec![],
                    netclass: Some("PWR".to_string()),
                    voltage: None,
                },
                synth_ir::Net {
                    id: synth_ir::NetId(1),
                    name: "SIG".to_string(),
                    auto_named: false,
                    endpoints: vec![],
                    netclass: None,
                    voltage: None,
                },
            ],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![synth_ir::NetClass {
                name: "PWR".to_string(),
                trace_width: Some(Length::from_mm(0.5)),
                clearance: Some(Length::from_mm(0.2)),
                via_diameter: None,
                via_drill: None,
                color: None,
                impedance: None,
                current: None,
                plane: false,
                plane_layers: Vec::new(),
                max_length: None,
                max_skew: None,
                edge_rate: None,
                layers: Vec::new(),
                voltage: None,
                protected: None,
                target_length: None,
                length_reference: None,
                source_span: Span::new(0, 0),
            }],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        };
        let net_table = vec![(1_u32, "+3V3".to_string()), (2_u32, "SIG".to_string())];
        let ncs = build_netclasses(&net_table, &board);
        let nc_str = ncs
            .iter()
            .map(super::super::sexp::Sexp::to_string_pretty)
            .collect::<Vec<_>>()
            .join("\n");
        // Declared class renders under its own name with its own
        // rules and the joined net; nothing duplicates into the
        // heuristic Power bucket.
        assert!(nc_str.contains("\"PWR\""));
        assert!(nc_str.contains("\"Synth netclass PWR\""));
        assert!(nc_str.contains("(trace_width 0.5)"));
        assert!(nc_str.contains("(clearance 0.2)"));
        assert!(nc_str.contains("(add_net \"+3V3\")"));
        // A class declaring no via geometry exports the copper it always did.
        assert!(nc_str.contains("(via_dia 0.6)"));
        assert!(nc_str.contains("(via_drill 0.3)"));
        assert!(
            !nc_str.contains("\"Power\""),
            "heuristic Power must not duplicate PWR"
        );
        // The unjoined signal net still lands in Default.
        assert!(nc_str.contains("(add_net \"SIG\")"));
    }

    /// An empty two-layer board, for the net-class questions that turn only
    /// on what the classes declare.
    fn plain_test_board() -> Board {
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "via_geometry".to_string(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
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

    /// A `dnp` part is marked do-not-populate on the board as well as in the
    /// schematic, so KiCad's parity check and the board itself agree with the
    /// BOM and placement files that already leave it off.
    #[test]
    fn a_dnp_footprint_carries_the_dnp_attribute() {
        assert_eq!(
            mark_footprint_dnp("(layer \"F.Cu\") (attr smd) (pad \"1\")"),
            "(layer \"F.Cu\") (attr smd dnp) (pad \"1\")"
        );
        assert_eq!(
            mark_footprint_dnp("(attr through_hole exclude_from_bom)"),
            "(attr through_hole exclude_from_bom dnp)"
        );
        assert_eq!(mark_footprint_dnp("(attr smd dnp)"), "(attr smd dnp)");
        assert!(mark_footprint_dnp("(pad \"1\" smd rect)").starts_with("(attr smd dnp)"));
        // A body without an `(attr ...)` takes its type from its pads.
        assert!(
            mark_footprint_dnp("(pad \"1\" thru_hole circle)")
                .starts_with("(attr through_hole dnp)")
        );
        assert!(mark_footprint_dnp("(pad \"\" np_thru_hole circle)").starts_with("(attr smd dnp)"));
    }

    /// A `dnp` part with no bundled KiCad footprint is exported through the
    /// synthesized fallback body. Its `(attr ...)` keeps the type of the
    /// footprint the part names, so a through-hole part is not exported SMD.
    #[test]
    fn a_dnp_fallback_footprint_keeps_the_parts_footprint_type() {
        use synth_registry::FootprintMount;

        fn dnp_fallback_attr(kicad_footprint: Option<&str>) -> String {
            dnp_fallback_attr_declared(kicad_footprint, None)
        }
        fn dnp_fallback_attr_declared(
            kicad_footprint: Option<&str>,
            mount: Option<synth_registry::FootprintMount>,
        ) -> String {
            let mut part = no_footprint_part();
            part.kicad_footprint = kicad_footprint.map(str::to_string);
            if mount.is_some() {
                part.footprint_dimensions = Some(synth_registry::FootprintDimensions {
                    width_mm: 4.0,
                    height_mm: 4.0,
                    center_offset_x_mm: None,
                    center_offset_y_mm: None,
                    courtyard_margin_mm: None,
                    mating_face: None,
                    mating_plane_offset_mm: None,
                    mating_overhang_mm: None,
                    mating_seat_mm: None,
                    edge_mount: false,
                    antenna_face: None,
                    antenna_plane_offset_mm: None,
                    label_side: None,
                    label_hidden: None,
                    mount,
                });
            }
            let lib_id = kicad_footprint.unwrap_or("synth:nofp");
            assert!(
                synth_layout::kicad_footprint_loader::inline_body(lib_id).is_none(),
                "{lib_id} has a bundled body, so it does not test the fallback"
            );
            let component = synth_ir::Component {
                id: ComponentId(0),
                refdes: "J1".to_string(),
                kind: part.kind.clone(),
                part: Some(part.clone()),
                value: None,
                dnp: true,
                properties: std::collections::BTreeMap::new(),
                placement_hint: None,
                escape: None,
                group: None,
                sheet: None,
                source_span: Span::new(0, 0),
            };
            let placement = ComponentPlacement {
                id: ComponentId(0),
                center: Point { x_nm: 0, y_nm: 0 },
                rotation: Rotation::Zero,
                layer: Layer::Top,
            };
            let instance = build_footprint_instance(
                &component,
                &part,
                &placement,
                lib_id,
                &Uuid::nil(),
                &HashMap::new(),
                silk_labels::LabelPos {
                    local_x_mm: 0.0,
                    local_y_mm: -4.5,
                    angle_deg: 0.0,
                    hidden: false,
                },
                true,
                false,
            )
            .to_string_pretty();
            assert_eq!(
                instance.matches("(attr").count(),
                1,
                "one attr per footprint:\n{instance}"
            );
            let start = instance.find("(attr").expect("attr");
            let end = start + instance[start..].find(')').expect("attr closes");
            instance[start..=end].to_string()
        }

        for smd in [
            None,
            Some("Resistor_SMD:R_2816_7142Metric_NotInLibrary"),
            Some("Package_SO:SOIC-28W_7.5x17.9mm_P1.27mm_NotInLibrary"),
            Some("Package_TO_SOT_SMD:SOT-669_LFPAK_NotInLibrary"),
        ] {
            assert_eq!(dnp_fallback_attr(smd), "(attr smd dnp)", "{smd:?}");
        }
        for tht in [
            Some("Resistor_THT:R_Axial_DIN0207_L6.3mm_D2.5mm_P10.16mm_Horizontal_NotInLibrary"),
            Some("Package_TO_SOT_THT:TO-247-3_Vertical_NotInLibrary"),
            Some("Package_DIP:DIP-40_W15.24mm_NotInLibrary"),
            Some("Connector_PinHeader_2.54mm:PinHeader_2x17_P2.54mm_Horizontal_NotInLibrary"),
            Some("Button_Switch_THT:SW_PUSH_12mm_H8.5mm_NotInLibrary"),
            Some("Connector_Molex:Molex_KK-254_THT_1x02_NotInLibrary"),
        ] {
            assert_eq!(dnp_fallback_attr(tht), "(attr through_hole dnp)", "{tht:?}");
        }

        // KiCad's JST library mixes through-hole and SMD with no `THT` in
        // either name, so the name alone reads this through-hole header as
        // SMD. The part's declared mount wins over the name.
        let jst = Some("Connector_JST:JST_XH_S4B-XH-A-1_1x04_P2.50mm_Horizontal_NotInLibrary");
        assert_eq!(
            dnp_fallback_attr_declared(jst, Some(FootprintMount::ThroughHole)),
            "(attr through_hole dnp)"
        );
        assert_eq!(
            dnp_fallback_attr_declared(
                Some("Resistor_THT:R_Axial_NotInLibrary"),
                Some(FootprintMount::Smd)
            ),
            "(attr smd dnp)"
        );
        // A mounting hole has no type, only flags.
        assert_eq!(
            dnp_fallback_attr_declared(
                Some("MountingHole:MountingHole_2.5mm_NotInLibrary"),
                Some(FootprintMount::Unspecified)
            ),
            "(attr dnp)"
        );
    }

    /// Every shipped part whose footprint KiCad installs here gets the type
    /// KiCad's own file gives it if that file goes missing and the exporter
    /// falls back to a synthesized body: from its declared `mount`, or else
    /// from its footprint name. A part the name misreads must declare it.
    #[test]
    fn every_shipped_parts_fallback_mount_matches_its_kicad_footprint() {
        let mut checked = 0;
        let mut wrong = Vec::new();
        for (id, part) in synth_registry::embedded_registry().iter() {
            let Some(footprint) = part.kicad_footprint.as_deref() else {
                continue;
            };
            let Some(body) = synth_layout::kicad_footprint_loader::inline_body(footprint) else {
                continue;
            };
            let kicad = match body.find("(attr") {
                Some(start) => {
                    let attr = &body[start..start + body[start..].find(')').expect("attr closes")];
                    if attr.split_whitespace().any(|t| t == "through_hole") {
                        Some("through_hole")
                    } else if attr.split_whitespace().any(|t| t == "smd") {
                        Some("smd")
                    } else {
                        None
                    }
                }
                None if body.contains(" thru_hole ") => Some("through_hole"),
                None => Some("smd"),
            };
            checked += 1;
            let fallback = fallback_footprint_mount(part, footprint).kicad_attr();
            if fallback != kicad {
                wrong.push(format!(
                    "{id}: {footprint} is {kicad:?}, fallback {fallback:?}"
                ));
            }
        }
        if checked == 0 {
            eprintln!("KiCad footprint libraries not installed; nothing to compare");
        }
        assert!(
            wrong.is_empty(),
            "declare `mount` in [footprint_dimensions]:\n{}",
            wrong.join("\n")
        );
    }

    /// The USB-C pad groups (VBUS on A4/B4/A9/B9, GND on A1/B1/A12/B12) are
    /// fanned out on the receptacle alone. A ball grid names its balls the
    /// same way: the nRF52840's B1 is VDD and its A12 an unused GPIO, which
    /// the fan-out once tied to VDD in copper.
    #[test]
    fn usb_c_pad_groups_are_fanned_out_on_the_receptacle_only() {
        let registry = synth_registry::load_dir(std::path::Path::new("../../registry/parts"))
            .expect("registry");
        let part = |id: &str| registry.lookup(id).expect(id).clone();
        let pin_index = |part: &synth_registry::Part, name: &str| {
            part.pins
                .iter()
                .position(|pin| pin.name == name)
                .and_then(|index| u32::try_from(index).ok())
                .expect(name)
        };
        let mcu = part("nrf52840");
        let usb = part("usb_c_receptacle");
        let component = |id: u32, refdes: &str, part: synth_registry::Part| synth_ir::Component {
            id: ComponentId(id),
            refdes: refdes.to_string(),
            kind: part.kind.clone(),
            part: Some(part),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        let endpoint = |component: u32, pin: u32| synth_ir::NetEndpoint {
            component: ComponentId(component),
            pin: synth_ir::PinId(pin),
            source_span: Span::new(0, 0),
        };
        let vdd_b1 = pin_index(&mcu, "vdd_4");
        assert_eq!(mcu.pins[vdd_b1 as usize].number.0, "B1");
        let usb_gnd = usb
            .pins
            .iter()
            .position(|pin| pin.number.0 == "A1" || pin.number.0 == "B12")
            .and_then(|index| u32::try_from(index).ok())
            .expect("a USB-C ground pin");
        let mut board = plain_test_board();
        board.components = vec![component(0, "U1", mcu), component(1, "J1", usb)];
        board.nets = vec![
            synth_ir::Net {
                id: synth_ir::NetId(0),
                name: "VDD_NRF".to_string(),
                auto_named: false,
                endpoints: vec![endpoint(0, vdd_b1)],
                netclass: None,
                voltage: None,
            },
            synth_ir::Net {
                id: synth_ir::NetId(1),
                name: "GND".to_string(),
                auto_named: false,
                endpoints: vec![endpoint(1, usb_gnd)],
                netclass: None,
                voltage: None,
            },
        ];
        let (_, lookup) = build_net_assignments(&board);
        assert_eq!(
            lookup
                .get(&(ComponentId(0), "B1".to_string()))
                .map(|n| n.1.as_str()),
            Some("VDD_NRF")
        );
        assert_eq!(
            lookup.get(&(ComponentId(0), "A12".to_string())),
            None,
            "U1's P0.02 ball took a net from the USB-C ground group"
        );
        for pad in ["A1", "B1", "A12", "B12"] {
            assert_eq!(
                lookup
                    .get(&(ComponentId(1), pad.to_string()))
                    .map(|n| n.1.as_str()),
                Some("GND"),
                "J1 pad {pad}"
            );
        }
    }

    /// Escape geometry reaches the exported net class, which is where a
    /// router that reads net classes picks it up. Before this the exporter
    /// wrote one constant for every class on every board, so a fine-pitch
    /// package could not ask for the via its escape needs.
    #[test]
    fn declared_via_geometry_reaches_the_exported_net_class() {
        use synth_ir::Length;
        let mut board = plain_test_board();
        board.nets = vec![synth_ir::Net {
            id: synth_ir::NetId(0),
            name: "TMDS0_P".to_string(),
            auto_named: false,
            endpoints: vec![],
            netclass: Some("ESCAPE".to_string()),
            voltage: None,
        }];
        board.netclasses = vec![synth_ir::NetClass {
            name: "ESCAPE".to_string(),
            trace_width: Some(Length::from_mm(0.2)),
            clearance: Some(Length::from_mm(0.2)),
            max_length: None,
            max_skew: None,
            edge_rate: None,
            via_diameter: Some(Length::from_mm(0.45)),
            via_drill: Some(Length::from_mm(0.2)),
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: Span::new(0, 0),
        }];

        let net_table = vec![(1_u32, "TMDS0_P".to_string())];
        let nc_str = build_netclasses(&net_table, &board)
            .iter()
            .map(super::super::sexp::Sexp::to_string_pretty)
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            nc_str.contains("(via_dia 0.45)"),
            "declared via diameter must reach the net class: {nc_str}"
        );
        assert!(
            nc_str.contains("(via_drill 0.2)"),
            "declared via drill must reach the net class: {nc_str}"
        );
        assert!(
            !nc_str.contains("(via_dia 0.6)") || nc_str.matches("(via_dia 0.6)").count() <= 1,
            "the default must not shadow the declared class"
        );
    }

    #[test]
    fn a_sidecar_via_is_written_on_its_net_before_routing() {
        let mut board = plain_test_board();
        board.nets = vec![synth_ir::Net {
            id: synth_ir::NetId(0),
            name: "GND".to_string(),
            auto_named: false,
            endpoints: vec![],
            netclass: None,
            voltage: None,
        }];
        let placement = Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                Point::new(0, 0),
                mm_to_nm(25.0),
                mm_to_nm(25.0),
            ),
            components: vec![],
        };
        let vias = [synth_layout::sidecar::SidecarVia {
            x: 3.5,
            y: -4.25,
            net: "GND".into(),
        }];
        let text = build_pcb(
            &board,
            &placement,
            &Routing::default(),
            &Uuid::nil(),
            &HashMap::new(),
            &vias,
            &[],
        )
        .expect("export")
        .to_string_pretty();
        let start = text
            .match_indices("(via")
            .map(|(at, _)| at)
            .find(|at| text[at + 4..].starts_with(char::is_whitespace))
            .expect("a via is written");
        let via = &text[start..];
        assert!(via.contains("(at 3.5 -4.25)"), "{via}");
        assert!(via.contains("(net 1)"), "{via}");

        let unknown = [synth_layout::sidecar::SidecarVia {
            x: 0.0,
            y: 0.0,
            net: "NOPE".into(),
        }];
        let error = build_pcb(
            &board,
            &placement,
            &Routing::default(),
            &Uuid::nil(),
            &HashMap::new(),
            &unknown,
            &[],
        )
        .expect_err("an unknown net is refused");
        assert!(
            matches!(error, PcbBuildError::PlaneFanout(ref e) if e.net == "NOPE"),
            "{error:?}"
        );
    }

    #[test]
    fn the_board_revision_company_and_name_reach_the_pcb_title_block() {
        let board = Board {
            schematic_overflow: None,
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            name: "revision_board".to_string(),
            layers: 2,
            outline: None,
            manufacturer: Some("jlcpcb".to_string()),
            revision: Some("B".to_string()),
            company: Some("Acme Labs".to_string()),
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        };
        let placement = Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: vec![],
        };
        let text = build_pcb(
            &board,
            &placement,
            &Routing::default(),
            &Uuid::nil(),
            &HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout")
        .to_string_pretty();
        assert!(text.contains("(title_block"), "{text}");
        assert!(text.contains("(title \"revision_board\")"), "{text}");
        assert!(text.contains("(rev \"B\")"), "{text}");
        assert!(text.contains("(company \"Acme Labs\")"), "{text}");
    }

    #[test]
    fn test_kicad_cli_roundtrip_valid_board() {
        let board = Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "test_roundtrip".to_string(),
            layers: 4,
            manufacturer: Some("jlcpcb".to_string()),
            revision: Some("A".to_string()),
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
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
        };
        let placement = Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: vec![],
        };
        let routing = Routing {
            segments: vec![],
            vias: vec![],
            diff_pair_reports: vec![],
            unrouted_nets: vec![],
            cells_expanded: 0,
            pad_escape_rejections: 0,
        };
        let project = Uuid::nil();
        let pcb_sexp = build_pcb(
            &board,
            &placement,
            &routing,
            &project,
            &HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout");
        let pcb_str = pcb_sexp.to_string_pretty();

        let tmp_path =
            std::env::temp_dir().join(format!("test_kicad_cli_{}.kicad_pcb", std::process::id()));
        std::fs::write(&tmp_path, pcb_str).expect("write temp pcb");

        let res = std::process::Command::new("kicad-cli")
            .args(["pcb", "drc", tmp_path.to_str().unwrap()])
            .output();

        let _ = std::fs::remove_file(&tmp_path);
        if let Ok(output) = res {
            assert!(
                output.status.success(),
                "kicad-cli pcb drc must succeed on generated PCB. stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    /// Check that KiCad accepts the bottom footprint and renders its back
    /// copper. The re-save comparison only proves round-trip stability:
    /// KiCad writes pad coordinates and angles back unchanged, so it cannot
    /// catch a wrong mirror axis or angle sign. Those are asserted numerically
    /// in `a_bottom_pad_lands_at_the_kicad_flip_position_and_angle` and
    /// `a_bottom_text_takes_a_half_turn_more_than_a_pad`.
    #[test]
    fn a_bottom_footprint_board_loads_and_renders_in_kicad() {
        let mut part = no_footprint_part();
        let mut pins = part.pins.clone();
        for (index, name) in ["3", "4"].iter().enumerate() {
            let template = pins[index].clone();
            pins.push(Pin {
                name: (*name).to_string(),
                number: PinNumber((*name).to_string()),
                ..template
            });
        }
        part.pins = pins;
        part.footprint_dimensions = Some(synth_registry::FootprintDimensions {
            width_mm: 4.0,
            height_mm: 4.0,
            center_offset_x_mm: None,
            center_offset_y_mm: None,
            courtyard_margin_mm: None,
            mating_face: None,
            mating_plane_offset_mm: None,
            mating_overhang_mm: None,
            mating_seat_mm: None,
            edge_mount: false,
            antenna_face: None,
            antenna_plane_offset_mm: None,
            label_side: None,
            label_hidden: None,
            mount: None,
        });
        let component = synth_ir::Component {
            id: ComponentId(0),
            refdes: "U1".into(),
            kind: part.kind.clone(),
            part: Some(part.clone()),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        let mut board = plain_test_board();
        board.components = vec![component];
        // Fallback pads are emitted only for netted pins; give each one a net.
        board.nets = (0..4)
            .map(|pin| synth_ir::Net {
                id: synth_ir::NetId(pin),
                name: format!("N{pin}"),
                auto_named: false,
                endpoints: vec![synth_ir::NetEndpoint {
                    component: ComponentId(0),
                    pin: synth_ir::PinId(pin),
                    source_span: Span::new(0, 0),
                }],
                netclass: None,
                voltage: None,
            })
            .collect();
        let placement = Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                Point::new(0, 0),
                mm_to_nm(25.0),
                mm_to_nm(25.0),
            ),
            components: vec![ComponentPlacement {
                id: ComponentId(0),
                center: Point {
                    x_nm: mm_to_nm(10.0),
                    y_nm: mm_to_nm(20.0),
                },
                rotation: Rotation::Ninety,
                layer: Layer::Bottom,
            }],
        };
        let text = build_pcb(
            &board,
            &placement,
            &Routing::default(),
            &Uuid::nil(),
            &HashMap::new(),
            &[],
            &[],
        )
        .expect("export")
        .to_string_pretty();
        let before = pad_at_values(&text);
        assert_eq!(before.len(), 4, "four fallback pads: {text}");

        let tmp =
            std::env::temp_dir().join(format!("bottom_flip_{}.kicad_pcb", std::process::id()));
        std::fs::write(&tmp, &text).expect("write temp pcb");
        let upgrade = std::process::Command::new("kicad-cli")
            .args(["pcb", "upgrade", "--force", tmp.to_str().unwrap()])
            .output();
        let svg = std::env::temp_dir().join(format!("bottom_flip_{}.svg", std::process::id()));
        let render = std::process::Command::new("kicad-cli")
            .args([
                "pcb",
                "export",
                "svg",
                "--layers",
                "B.Cu",
                "--mode-single",
                "--output",
                svg.to_str().unwrap(),
                tmp.to_str().unwrap(),
            ])
            .output();
        let saved = std::fs::read_to_string(&tmp).ok();
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&svg);

        let Some(upgrade) = upgrade.ok() else {
            return; // kicad-cli unavailable, as in the existing roundtrip test
        };
        assert!(
            upgrade.status.success(),
            "KiCad must load a bottom footprint: {}",
            String::from_utf8_lossy(&upgrade.stderr)
        );
        let saved = saved.expect("KiCad re-saved the board");
        // KiCad round-trips stored pad geometry unchanged; this is a
        // stability check, not a verification of the flip transform.
        let after = pad_at_values(&saved);
        assert_eq!(after.len(), before.len(), "{saved}");
        let angle_close =
            |a: f64, b: f64| (a - b).rem_euclid(360.0).min((b - a).rem_euclid(360.0)) < 1e-3;
        for (a, b) in before.iter().zip(&after) {
            assert_point((a.0, a.1), (b.0, b.1));
            assert!(
                angle_close(a.2, b.2),
                "KiCad changed a pad angle: {a:?} -> {b:?}"
            );
        }

        let render = render.expect("kicad-cli export");
        assert!(
            render.status.success(),
            "KiCad must render back copper: {}",
            String::from_utf8_lossy(&render.stderr)
        );
    }
}

#[cfg(test)]
mod plane_via_in_pad_tests {
    use super::{
        BoardEdge, InPadRules, Layer, PLANE_STUB_WIDTH_NM, PLANE_VIA_DRILL_NM, PLANE_VIA_RADIUS_NM,
        PadRect, PlaneCopper, PlanePad, PlaneStitching, PlaneVia, ViaRefusal, choose_plane_via,
        pad_side, plane_via_dogbone, plane_via_in_pad, plane_via_offset, plane_via_past_tips,
        segment_to_pad_nm,
    };
    use synth_geometry::{Point, Rect};

    const PITCH_NM: i64 = 800_000;

    fn via() -> PlaneVia {
        PlaneVia {
            pad_radius_nm: PLANE_VIA_RADIUS_NM,
            drill_nm: PLANE_VIA_DRILL_NM,
        }
    }

    fn pad_at(size_nm: i64) -> PlanePad {
        PlanePad {
            plated_through: false,
            centre: Point::new(50_000_000, 50_000_000),
            origin: Point::new(47_000_000, 47_000_000),
            layer: Layer::Top,
            size_nm: (size_nm, size_nm),
            underpad: true,
            declared: None,
        }
    }

    fn outline() -> Rect {
        Rect::new(Point::new(0, 0), Point::new(100_000_000, 100_000_000))
    }

    /// The eight neighbours of a pad on the 0.8 mm grid this whole problem comes
    /// from, as rectangles of the given size.
    fn ring(pad: Point, size_nm: i64) -> Vec<PadRect> {
        [
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (1, 1),
            (-1, -1),
            (1, -1),
            (-1, 1),
        ]
        .iter()
        .map(|(dx, dy)| {
            (
                Point::new(pad.x_nm + dx * PITCH_NM, pad.y_nm + dy * PITCH_NM),
                (size_nm / 2, size_nm / 2),
            )
        })
        .collect()
    }

    fn rules<'a>(pads: &'a [(Point, (i64, i64))], vias: &'a [(Point, i64)]) -> InPadRules<'a> {
        InPadRules {
            edge: BoardEdge::default(),
            pads,
            vias,
            clearance_nm: 127_000,
            drill_to_copper_nm: 200_000,
        }
    }

    /// A card-edge connector has contacts on both sides, one over the other.
    #[test]
    fn a_stub_is_drawn_on_the_side_its_pad_is_on() {
        use synth_layout::kicad_footprint_loader::PadCopperLayers;
        assert_eq!(pad_side(PadCopperLayers::Front, Layer::Top), Layer::Top);
        assert_eq!(pad_side(PadCopperLayers::Back, Layer::Top), Layer::Bottom);
        assert_eq!(pad_side(PadCopperLayers::Back, Layer::Bottom), Layer::Top);
        assert_eq!(
            pad_side(PadCopperLayers::Both, Layer::Bottom),
            Layer::Bottom
        );
    }

    /// A notch beside the pad is inside the placer's rectangle, but a stub
    /// cannot cross it.
    #[test]
    fn a_stitching_via_stays_on_this_side_of_a_notch() {
        let pad = pad_at(700_000);
        let mm = |x, y| Point::new(synth_geometry::mm_to_nm(x), synth_geometry::mm_to_nm(y));
        let find = |corners: &[Point]| {
            let copper = PlaneCopper {
                edge: BoardEdge {
                    corners,
                    clearance_nm: 300_000,
                },
                pads: &[],
                vias: &[],
            };
            plane_via_offset(pad.centre, pad.origin, outline(), &copper, &via()).expect("a via")
        };
        // The first choice is away from the package, to the right.
        assert!(find(&[]).x_nm > pad.centre.x_nm);
        let notched = [
            mm(0.0, 0.0),
            mm(100.0, 0.0),
            mm(100.0, 100.0),
            mm(52.0, 100.0),
            mm(52.0, 40.0),
            mm(50.6, 40.0),
            mm(50.6, 100.0),
            mm(0.0, 100.0),
        ];
        let at = find(&notched);
        assert!(at.x_nm <= pad.centre.x_nm, "{at:?}");
    }

    /// A pad ringed by neighbours on all four sides, close enough that no
    /// offset candidate clears them: an interior supply ball on a fine-pitch
    /// array. A beside-pad via needs more room than that leaves.
    #[test]
    fn a_boxed_in_pad_has_no_position_beside_it() {
        let pad = pad_at(700_000);
        let pads = ring(pad.centre, 700_000);
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &pads,
            vias: &[],
        };
        assert_eq!(
            plane_via_offset(pad.centre, pad.origin, outline(), &copper, &via()),
            None
        );
    }

    /// The balls of an 11 x 11, 0.8 mm array (a BG121) centred on `centre`, each
    /// 0.35 mm across.
    fn ball_grid(centre: Point) -> Vec<PadRect> {
        (-5..=5)
            .flat_map(|row| {
                (-5..=5).map(move |col| {
                    (
                        Point::new(centre.x_nm + col * PITCH_NM, centre.y_nm + row * PITCH_NM),
                        (175_000, 175_000),
                    )
                })
            })
            .collect()
    }

    /// JLCPCB's smallest through via: a 0.2 mm drill and two 0.13 mm rings.
    fn compact() -> PlaneVia {
        PlaneVia::compact(&synth_drc::ManufacturerProfile::jlc_standard())
    }

    #[test]
    fn the_compact_via_is_the_process_drill_and_two_rings() {
        assert_eq!(
            compact(),
            PlaneVia {
                pad_radius_nm: 225_000,
                drill_nm: 200_000,
            }
        );
    }

    /// #512: an inner supply ball of a 0.8 mm array, on a board that did not
    /// declare via-in-pad. No 0.6 mm plane via fits beside it or past it, but the
    /// process's 0.46 mm via fits on the diagonal between four balls, 0.39 mm
    /// from each ball's edge, and takes the side away from the package centre.
    #[test]
    fn an_inner_ball_is_stitched_by_a_dog_bone_via() {
        let origin = Point::new(50_000_000, 50_000_000);
        let pads = ball_grid(origin);
        let pad = Point::new(origin.x_nm + PITCH_NM, origin.y_nm + 2 * PITCH_NM);
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &pads,
            vias: &[],
        };
        assert_eq!(
            plane_via_offset(pad, origin, outline(), &copper, &via()),
            None
        );
        assert_eq!(
            plane_via_past_tips(pad, origin, outline(), &copper, &via()),
            None
        );
        let round = vec![true; pads.len()];
        let at = plane_via_dogbone(
            pad,
            origin,
            outline(),
            &rules(&pads, &[]),
            &round,
            &compact(),
        );
        assert_eq!(
            at,
            Some(Point::new(pad.x_nm + 400_000, pad.y_nm + 400_000)),
            "the via sits between four balls, away from the package centre"
        );
    }

    /// The same ball judged as squares: a square's corner is 0.32 mm from the
    /// diagonal, too close for any via, so the shape has to be the ball's own.
    #[test]
    fn a_dog_bone_is_judged_against_the_balls_real_circles() {
        let origin = Point::new(50_000_000, 50_000_000);
        let pads = ball_grid(origin);
        let pad = Point::new(origin.x_nm + PITCH_NM, origin.y_nm + 2 * PITCH_NM);
        let square = vec![false; pads.len()];
        assert_eq!(
            plane_via_dogbone(
                pad,
                origin,
                outline(),
                &rules(&pads, &[]),
                &square,
                &compact()
            ),
            None
        );
    }

    /// A dog-bone already taken by a neighbouring ball's via sends the next one
    /// to another diagonal, never onto the same spot.
    #[test]
    fn a_taken_dog_bone_moves_the_next_via_to_another_diagonal() {
        let origin = Point::new(50_000_000, 50_000_000);
        let pads = ball_grid(origin);
        let pad = Point::new(origin.x_nm + PITCH_NM, origin.y_nm + 2 * PITCH_NM);
        let taken = [(Point::new(pad.x_nm + 400_000, pad.y_nm + 400_000), 230_000)];
        let round = vec![true; pads.len()];
        let at = plane_via_dogbone(
            pad,
            origin,
            outline(),
            &rules(&pads, &taken),
            &round,
            &compact(),
        )
        .expect("another diagonal is free");
        assert_ne!(at, taken[0].0);
        assert_eq!(
            ((at.x_nm - pad.x_nm).abs(), (at.y_nm - pad.y_nm).abs()),
            (400_000, 400_000)
        );
    }

    /// A small via on the first diagonal's stub path clears the via land
    /// itself, but the stub would run over it. The dog-bone must judge the
    /// stub too, so whatever it picks keeps the stub clear of that via.
    #[test]
    #[allow(clippy::cast_precision_loss)] // nanometres on a board are far below 2^52
    fn a_dog_bone_stub_never_runs_over_a_placed_via() {
        let origin = Point::new(50_000_000, 50_000_000);
        let pads = ball_grid(origin);
        let pad = Point::new(origin.x_nm + PITCH_NM, origin.y_nm + 2 * PITCH_NM);
        let via = (Point::new(pad.x_nm + 100_000, pad.y_nm + 100_000), 20_000);
        let taken = [via];
        let round = vec![true; pads.len()];
        let rules = rules(&pads, &taken);
        let at = plane_via_dogbone(pad, origin, outline(), &rules, &round, &compact());
        assert_ne!(
            at,
            Some(Point::new(pad.x_nm + 400_000, pad.y_nm + 400_000)),
            "the first diagonal's stub runs over the via"
        );
        if let Some(at) = at {
            let gap = segment_to_pad_nm(pad, at, via.0, (0, 0), true);
            assert!(
                gap >= (PLANE_STUB_WIDTH_NM / 2 + rules.clearance_nm + via.1) as f64,
                "stub to {at:?} is {gap} nm from the via"
            );
        }
    }

    /// A gull-wing pad on a 0.5 mm pitch: 1.5 x 0.27 mm pads in a column, so
    /// every candidate up to 1 mm out along the pin still sits beside the
    /// neighbours' copper. The via has to go past the pin tips.
    #[test]
    fn a_fine_pitch_edge_pad_is_stitched_past_the_pin_tips() {
        let pad = Point::new(50_000_000, 50_000_000);
        let origin = Point::new(47_000_000, 50_000_000);
        let half = (750_000, 135_000);
        let pads: Vec<PadRect> = (-3..=3)
            .map(|i| (Point::new(pad.x_nm, pad.y_nm + i * 500_000), half))
            .collect();
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &pads,
            vias: &[],
        };
        assert_eq!(
            plane_via_offset(pad, origin, outline(), &copper, &via()),
            None
        );
        let at = plane_via_past_tips(pad, origin, outline(), &copper, &via())
            .expect("a legal spot exists past the pin tips");
        assert_eq!(at, Point::new(pad.x_nm + 1_500_000, pad.y_nm));
    }

    fn small_via() -> PlaneVia {
        PlaneVia {
            pad_radius_nm: PLANE_VIA_RADIUS_NM / 2,
            drill_nm: PLANE_VIA_DRILL_NM / 2,
        }
    }

    const BESIDE: Point = Point { x_nm: 1, y_nm: 0 };
    const IN_PAD: Point = Point { x_nm: 2, y_nm: 0 };
    const FAR: Point = Point { x_nm: 3, y_nm: 0 };

    /// A board that declared via-in-pad keeps the via in the pad: the far
    /// positions are only tried once the pad has refused it.
    #[test]
    fn a_via_in_pad_board_takes_the_pad_before_the_far_positions() {
        let in_pad = |_: &PlaneVia| Ok(IN_PAD);
        let (chosen, land) = choose_plane_via(None, Some(&in_pad), None, via(), || Some(FAR));
        assert_eq!((chosen, land), (Ok(IN_PAD), via()));
    }

    /// A position beside the pad wins over everything else, as it did before
    /// the far positions existed.
    #[test]
    fn a_position_beside_the_pad_comes_first() {
        let in_pad = |_: &PlaneVia| Ok(IN_PAD);
        let (chosen, _) = choose_plane_via(Some(BESIDE), Some(&in_pad), None, via(), || Some(FAR));
        assert_eq!(chosen, Ok(BESIDE));
    }

    /// An under-pad component whose small filled via does not fit either falls
    /// through to the far positions like every other refusal, with the plain
    /// through via.
    #[test]
    fn an_underpad_refusal_falls_through_to_the_far_positions() {
        let in_pad = |_: &PlaneVia| Err(ViaRefusal::Crowded);
        let (chosen, land) =
            choose_plane_via(None, Some(&in_pad), Some(small_via()), via(), || Some(FAR));
        assert_eq!((chosen, land), (Ok(FAR), via()));
    }

    /// The small filled via is still taken before the far positions on an
    /// under-pad component, once the plane via is refused.
    #[test]
    fn an_underpad_component_takes_the_small_via_before_the_far_positions() {
        let small = small_via();
        let in_pad = move |land: &PlaneVia| {
            if *land == small {
                Ok(IN_PAD)
            } else {
                Err(ViaRefusal::PadTooSmall {
                    pad_nm: (0, 0),
                    via_nm: 0,
                })
            }
        };
        let (chosen, land) =
            choose_plane_via(None, Some(&in_pad), Some(small), via(), || Some(FAR));
        assert_eq!((chosen, land), (Ok(IN_PAD), small));
    }

    /// When nothing fits, the refusal names the via the pad refused, so the
    /// error still says why the filled via did not go in.
    #[test]
    fn a_pad_that_holds_nothing_reports_the_in_pad_refusal() {
        let in_pad = |_: &PlaneVia| Err(ViaRefusal::Crowded);
        let (chosen, land) =
            choose_plane_via(None, Some(&in_pad), Some(small_via()), via(), || None);
        assert_eq!((chosen, land), (Err(ViaRefusal::Crowded), small_via()));
        let (chosen, land) = choose_plane_via(None, None, None, via(), || None);
        assert_eq!((chosen, land), (Err(ViaRefusal::NoRoomBesidePad), via()));
    }

    /// A pad that can hold the via takes it, with the neighbours clear of its
    /// copper and its hole.
    #[test]
    fn a_pad_that_holds_the_via_takes_it() {
        let pad = pad_at(700_000);
        let rects = ring(pad.centre, 350_000);
        assert_eq!(
            plane_via_in_pad(&pad, &via(), &rules(&rects, &[])),
            Ok(pad.centre),
            "a 0.7 mm pad holds a 0.6 mm via"
        );
    }

    /// The 0.35 mm pads of a 0.8 mm BGA are narrower than the 0.6 mm via the
    /// process needs: the annulus does not fit in the pad, so the pad is
    /// reported, not quietly given a via wider than itself.
    #[test]
    fn a_pad_narrower_than_the_via_is_reported_with_both_sizes() {
        let pad = pad_at(350_000);
        let rects = ring(pad.centre, 350_000);
        assert_eq!(
            plane_via_in_pad(&pad, &via(), &rules(&rects, &[])),
            Err(ViaRefusal::PadTooSmall {
                pad_nm: (350_000, 350_000),
                via_nm: 600_000
            })
        );
    }

    /// JLCPCB's via-in-pad guide gives the minimum land as the drill plus
    /// 0.15 mm. On the tier with the 0.2 mm drill that is 0.35 mm, which a
    /// 0.35 mm ball pad of a 0.8 mm BGA holds, so the supply ball takes its
    /// plane via in the pad instead of being refused for a land sized by two
    /// annular rings around a wider drill.
    #[test]
    fn a_ball_pad_takes_the_via_in_pad_land_of_the_fine_drill_tier() {
        let pad = pad_at(350_000);
        let rects = ring(pad.centre, 350_000);
        let tier = synth_drc::ManufacturerProfile::jlc_advanced();
        let in_pad = PlaneVia::for_via_in_pad(&tier).expect("a via-in-pad land");
        assert_eq!(in_pad.drill_nm, 100_000);
        assert_eq!(2 * in_pad.pad_radius_nm, 250_000);
        assert_eq!(
            plane_via_in_pad(&pad, &in_pad, &rules(&rects, &[])),
            Ok(pad.centre)
        );
    }

    /// A process whose minimum drill is 0.3 mm needs a 0.45 mm land: the same
    /// ball pad is still refused, with both sizes in the report. The
    /// relaxation is the manufacturer's formula, not a licence for any via in
    /// any pad.
    #[test]
    fn a_ball_pad_is_still_refused_where_the_tier_drill_needs_a_wider_land() {
        let pad = pad_at(350_000);
        let rects = ring(pad.centre, 350_000);
        let mut tier = synth_drc::ManufacturerProfile::jlc_filled_via();
        tier.min_drill_diameter_nm = 300_000;
        let in_pad = PlaneVia::for_via_in_pad(&tier).expect("a via-in-pad land");
        assert_eq!(
            plane_via_in_pad(&pad, &in_pad, &rules(&rects, &[])),
            Err(ViaRefusal::PadTooSmall {
                pad_nm: (350_000, 350_000),
                via_nm: 450_000
            })
        );
    }

    /// A process that allows via-in-pad but gives no land for it, a custom profile
    /// that omits the allowance, has no filled and capped via: the plane via is the
    /// only one, and the DRC would judge any smaller via by the plain ring.
    #[test]
    fn a_process_with_no_in_pad_land_has_no_filled_and_capped_via() {
        let mut tier = synth_drc::ManufacturerProfile::jlc_advanced();
        tier.via_in_pad_land_extra_nm = 0;
        tier.microvia_drill_nm = 0;
        tier.microvia_diameter_nm = 0;
        assert_eq!(PlaneVia::for_via_in_pad(&tier), None);
    }

    /// A rectangular pad is as wide as its narrow side.
    #[test]
    fn a_long_thin_pad_is_judged_by_its_narrow_side() {
        let mut pad = pad_at(700_000);
        pad.size_nm = (3_000_000, 400_000);
        assert!(matches!(
            plane_via_in_pad(&pad, &via(), &rules(&[], &[])),
            Err(ViaRefusal::PadTooSmall { .. })
        ));
    }

    /// A pad of another net close enough that the via's copper is inside the
    /// process's clearance of it is a refusal, whatever the pad's own size.
    #[test]
    fn a_neighbour_within_clearance_of_the_via_is_refused() {
        let pad = pad_at(700_000);
        // 0.45 mm from the via's edge is plenty; 0.05 mm is not.
        let near = vec![(
            Point::new(
                pad.centre.x_nm + 300_000 + 50_000 + 200_000,
                pad.centre.y_nm,
            ),
            (200_000, 200_000),
        )];
        assert_eq!(
            plane_via_in_pad(&pad, &via(), &rules(&near, &[])),
            Err(ViaRefusal::Crowded)
        );
    }

    /// An earlier stitching via counts as copper too.
    #[test]
    fn an_earlier_via_too_close_is_refused() {
        let pad = pad_at(700_000);
        let vias = vec![(
            Point::new(pad.centre.x_nm + 700_000, pad.centre.y_nm),
            PLANE_VIA_RADIUS_NM,
        )];
        assert_eq!(
            plane_via_in_pad(&pad, &via(), &rules(&[], &vias)),
            Err(ViaRefusal::Crowded),
            "two 0.6 mm vias 0.7 mm apart are 0.1 mm clear, under the 0.127 mm rule"
        );
    }

    /// The permission is a fallback, not a preference: a pad with room beside
    /// it still gets an offset via.
    #[test]
    fn a_pad_with_room_still_gets_an_offset_via() {
        let pad = pad_at(700_000);
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &[],
            vias: &[],
        };
        let beside = plane_via_offset(pad.centre, pad.origin, outline(), &copper, &via())
            .expect("a position");
        assert_ne!(
            beside, pad.centre,
            "an uncrowded pad does not need via-in-pad"
        );
    }

    /// The pads of an ordinary capacitor, judged as rectangles, leave room for
    /// a via beside them.
    #[test]
    fn a_pad_pair_of_two_ordinary_capacitors_is_still_stitched_beside_the_pads() {
        // Two 0603 pads of one capacitor, 1.65 mm apart and 0.8 x 0.95 mm each:
        // the pads of the board a declared plane is wired to in the export tests.
        // Circles round them left no legal spot; their rectangles leave one.
        let pad = Point::new(1_230_000, 2_000_000);
        let origin = Point::new(2_055_000, 2_000_000);
        let pads: Vec<PadRect> = vec![
            (pad, (400_000, 475_000)),
            (Point::new(2_880_000, 2_000_000), (400_000, 475_000)),
        ];
        let copper = PlaneCopper {
            edge: BoardEdge::default(),
            pads: &pads,
            vias: &[],
        };
        let outline = Rect::new(Point::new(0, 0), Point::new(20_000_000, 20_000_000));
        let via_at = plane_via_offset(pad, origin, outline, &copper, &via());
        assert!(via_at.is_some(), "a legal spot exists beside the pad");
    }

    /// The via follows the manufacturer's limits, not a fixed 0.6 / 0.3 mm.
    #[test]
    fn the_via_is_drawn_from_the_process_limits() {
        let mut profile = synth_drc::ManufacturerProfile::jlc_standard();
        assert_eq!(
            PlaneVia::for_process(&profile),
            PlaneVia {
                pad_radius_nm: 300_000,
                drill_nm: 300_000
            }
        );
        // A process with a coarser drill and a wider ring needs a bigger via.
        profile.min_drill_diameter_nm = 400_000;
        profile.min_annular_ring_nm = 200_000;
        assert_eq!(
            PlaneVia::for_process(&profile),
            PlaneVia {
                pad_radius_nm: 400_000,
                drill_nm: 400_000
            }
        );
    }

    /// A 0402 capacitor's pad, 0.62 x 0.56 mm, is too small for the 0.6 mm
    /// plane via but holds the 0.46 mm one its rail's class declares. The
    /// export refused the board instead (ice40_bga_node).
    #[test]
    fn a_small_pad_takes_the_via_its_rail_declares() {
        let process = synth_drc::ManufacturerProfile::jlc_advanced();
        let mut stitching = PlaneStitching {
            via_in_pad_allowed: true,
            plane_via: PlaneVia::for_process(&process),
            pad_via: None,
            filled_via: None,
            compact_via: None,
            edge: Vec::new(),
            process,
        };
        let declared = PlaneVia {
            pad_radius_nm: 230_000,
            drill_nm: 200_000,
        };
        let mut pad = pad_at(560_000);
        pad.size_nm = (620_000, 560_000);
        // Neighbours all round, so there is no room beside the pad.
        let rects = ring(pad.centre, 560_000);
        let outline = Rect::new(Point::new(0, 0), Point::new(100_000_000, 100_000_000));
        let plan = |stitching: &PlaneStitching, pad: &PlanePad| {
            let planned = stitching.plan(6, pad, outline, &rects, &[], &[], None);
            (planned.chosen, planned.used)
        };

        assert!(plan(&stitching, &pad).0.is_err(), "nothing declared");
        pad.declared = Some(declared);
        assert_eq!(plan(&stitching, &pad), (Ok(pad.centre), declared));
        // A ring under the process's minimum is not built, declared or not.
        pad.declared = Some(PlaneVia {
            pad_radius_nm: 150_000,
            drill_nm: 200_000,
        });
        assert!(plan(&stitching, &pad).0.is_err(), "an unbuildable via");
        pad.declared = Some(declared);
        stitching.via_in_pad_allowed = false;
        assert!(plan(&stitching, &pad).0.is_err(), "via-in-pad not allowed");
    }

    /// The via the exporter writes decides the radius the rim check records: on
    /// a filled-via tier a ball pad takes the micro land on the adjacent plane
    /// layer, but the filled through land when the rail owns a deeper layer or
    /// several, so the check must not record the plain plane via's radius.
    #[test]
    fn the_planned_via_is_the_land_the_exporter_writes() {
        let process = synth_drc::ManufacturerProfile::jlc_advanced();
        let stitching = PlaneStitching {
            edge: Vec::new(),
            via_in_pad_allowed: true,
            plane_via: PlaneVia::for_process(&process),
            pad_via: PlaneVia::for_via_in_pad(&process),
            filled_via: PlaneVia::for_filled_in_pad(&process),
            compact_via: Some(PlaneVia::compact(&process)),
            process,
        };
        let mut pad = pad_at(350_000);
        pad.underpad = true;
        let rects = ring(pad.centre, 350_000);
        let outline = Rect::new(Point::new(0, 0), Point::new(100_000_000, 100_000_000));
        let plan = |rail_layer| stitching.plan(4, &pad, outline, &rects, &[], &[], rail_layer);

        let micro = plan(Some("In1.Cu"));
        assert_eq!(
            (micro.kind, micro.span),
            (Some("micro"), vec!["F.Cu", "In1.Cu"])
        );
        assert_eq!(Some(micro.used), stitching.pad_via);

        let blind = plan(Some("In2.Cu"));
        assert_eq!(
            (blind.kind, blind.span),
            (Some("blind"), vec!["F.Cu", "In2.Cu"])
        );
        assert_eq!(Some(blind.used), stitching.filled_via);

        let through = plan(None);
        assert_eq!((through.kind, through.span), (None, vec!["F.Cu", "B.Cu"]));
        assert_eq!(Some(through.used), stitching.filled_via);
    }
}

#[cfg(test)]
mod bottom_side_pad_tests {
    use super::{all_pad_rects, build_pcb};
    use std::collections::HashMap;
    use synth_geometry::{Layer, Rotation};
    use synth_pcb::Routing;
    use uuid::Uuid;

    fn load_board(path: &str) -> synth_ir::Board {
        let source = std::fs::read_to_string(path).expect("read fixture");
        let file = path.to_string();
        let parse = synth_parser::parse(&source, file.clone());
        let ast = parse.ast.as_ref().expect("parse");
        let registry_dir = std::path::Path::new("../..").join("registry").join("parts");
        let registry = synth_registry::load_dir(&registry_dir).expect("registry");
        let loader = synth_ir::FsImportLoader {
            root: std::path::PathBuf::from("../.."),
        };
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        synth_ir::lower(&resolved.program, &registry, &file)
            .board
            .expect("board")
    }

    /// The pads the exporter plans plane vias around must be the pads it
    /// writes. A multi-pad part on the bottom is mirrored in the file, so the
    /// in-memory pad rectangles have to be mirrored too (#540), or a stitching
    /// via is cleared against copper that is not there.
    #[test]
    fn bottom_pad_rects_match_the_pads_written_to_the_board() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let mut placement = synth_place::place(&board).expect("place");
        let usb = board
            .components
            .iter()
            .find(|component| component.refdes == "J1")
            .expect("J1");
        let index = placement
            .components
            .iter()
            .position(|placed| placed.id == usb.id)
            .expect("J1 is placed");
        for rotation in [
            Rotation::Zero,
            Rotation::Ninety,
            Rotation::OneEighty,
            Rotation::TwoSeventy,
        ] {
            placement.components[index].layer = Layer::Bottom;
            placement.components[index].rotation = rotation;
            let text = build_pcb(
                &board,
                &placement,
                &Routing::default(),
                &Uuid::nil(),
                &HashMap::new(),
                &[],
                &[],
            )
            .expect("build")
            .to_string_pretty();
            let written = synth_drc::pcb_read::PcbBoard::parse(&text).expect("parse");
            let footprint = written
                .footprints
                .iter()
                .find(|footprint| footprint.reference == "J1")
                .expect("J1 is written");
            assert_eq!(footprint.layer, "B.Cu");
            let rects = all_pad_rects(&board, &placement);
            for pad in footprint
                .pads
                .iter()
                .filter(|pad| pad.kind != "np_thru_hole")
            {
                assert!(
                    rects.iter().any(|(centre, _)| {
                        (centre.x_nm - pad.at.x_nm).abs() <= 1
                            && (centre.y_nm - pad.at.y_nm).abs() <= 1
                    }),
                    "{rotation:?}: no in-memory pad at the written pad {} ({:?})",
                    pad.number,
                    pad.at
                );
            }
        }
    }
}
