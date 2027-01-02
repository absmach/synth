// SPDX-License-Identifier: Apache-2.0

//! Top-level export: orchestrates project, schematic, library, BOM.
//!
//! Given an `&Board` and an output directory, writes the four
//! artifacts and returns a [`ExportResult`] describing what was
//! written. I/O errors are converted to [`ExportError`].

use std::path::{Path, PathBuf};

use serde_json::json;
use thiserror::Error;

use synth_geometry::{Point, Rect, Rotation, mm_to_nm};
use synth_ir::Board;

use crate::bom;
use crate::pcb;
use crate::schematic;
use crate::symbol_lib;
use crate::uuid_v5;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("could not create output directory {path:?}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not write {path:?}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not serialize project file: {source}")]
    SerializeProject {
        #[source]
        source: serde_json::Error,
    },
    #[error("could not serialize group boxes: {source}")]
    SerializeGroups {
        #[source]
        source: serde_json::Error,
    },
    #[error("could not serialize placement fitness: {source}")]
    SerializeFitness {
        #[source]
        source: serde_json::Error,
    },
    #[error("placement failed: {source}")]
    Placement {
        #[source]
        source: synth_place::PlaceError,
    },
    #[error("{0}")]
    Sidecar(#[from] synth_layout::sidecar::SidecarError),
    #[error("power-plane fanout failed: net `{net}`: {detail}")]
    PlaneFanout { net: String, detail: String },
    #[error("keepout export failed: keepout `{name}`: {detail}")]
    Keepout { name: String, detail: String },
    #[error(
        "the board declares {count} layers; the exporter supports even copper counts from 2 through 32"
    )]
    UnsupportedLayers { count: u32 },
    #[error("placement validation failed: {}", summarize_diagnostics(.diagnostics))]
    PlacementValidation {
        diagnostics: Vec<synth_diagnostics::Diagnostic>,
    },
}

fn summarize_diagnostics(diagnostics: &[synth_diagnostics::Diagnostic]) -> String {
    diagnostics
        .iter()
        .map(|d| format!("[{}] {}", d.code, d.title))
        .collect::<Vec<_>>()
        .join("; ")
}

fn validate_export_keepouts(
    board: &Board,
    placement: &synth_place::Placement,
) -> Result<(), ExportError> {
    let diagnostics = synth_validate::validate_placement_keepouts(board, placement, &board.name);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(ExportError::PlacementValidation { diagnostics })
    }
}

#[derive(Debug, Clone)]
pub struct ExportResult {
    pub out_dir: PathBuf,
    pub project_path: PathBuf,
    pub schematic_path: PathBuf,
    pub library_path: PathBuf,
    pub pcb_path: PathBuf,
    pub bom_path: PathBuf,
    /// Warnings the schematic builder raised while writing the files,
    /// e.g. `W-SYNTH-LABEL-001` for a name label with no clear segment
    /// anywhere on its net. Non-fatal; the CLI surfaces them so a bad
    /// label placement is not silent.
    pub warnings: Vec<synth_diagnostics::Diagnostic>,
}

/// Write the core artifacts (project, schematic, symbol library, PCB and BOM)
/// and return their paths. The output directory is created if absent. Files
/// inside an existing directory are overwritten. `pnp.csv` is opt-in via the
/// `pnp` argument on [`export_with_sidecars`] and its peers.
pub fn export(board: &Board, out_dir: &Path) -> Result<ExportResult, ExportError> {
    export_with_sidecars(board, out_dir, &Sidecars::default(), false)
}

/// The two layout-override files an export applies, one per coordinate
/// space.
///
/// They share a file schema and nothing else: `schematic` positions are
/// sheet millimetres and drive the drawn sheet, `placement` positions are
/// board millimetres and drive the placer and router. They are separate
/// fields because passing one file for both is exactly the bug this split
/// fixed — the placement sidecar was auto-resolved for the schematic too, so
/// board-millimetre positions landed on the page, overflowed A2, and split
/// the export into one near-empty sheet per group.
#[derive(Debug, Clone, Default)]
pub struct Sidecars {
    /// `<design>.schematic.layout.toml` — sheet millimetres.
    pub schematic: Option<PathBuf>,
    /// `<design>.placement.layout.toml` — board millimetres.
    pub placement: Option<PathBuf>,
    /// `<design>.copper.toml` — an imported board's own copper.
    ///
    /// When set, the export does not synthesize ground planes or plane-fence
    /// vias: the project brought its copper, and adding a pour of Synth's own
    /// would put new copper on the board the import did not describe.
    pub copper: Option<PathBuf>,
}

impl Sidecars {
    /// Both namespaces resolved from a `.synth` design path, honouring each
    /// kind's own convention.
    ///
    /// The preferred entry point: it is the only place that decides which
    /// file belongs to which coordinate space.
    pub fn resolve_for(design: &Path) -> Self {
        let copper = crate::copper::sidecar_path_for(design);
        Self {
            schematic: synth_layout::schematic_sidecar_path(design),
            placement: synth_layout::placement_sidecar_path(design),
            copper: copper.is_file().then_some(copper),
        }
    }

    /// Both namespaces resolved, but never the copper sidecar.
    ///
    /// The copper sidecar suppresses the automatic planes because a normal
    /// export merges the sidecar's own copper in their place. A caller that
    /// writes the un-routed baseline — a router that routes from the netlist,
    /// or the library export a caller merges afterwards — must not lose the
    /// planes to a sidecar it is not going to use.
    #[must_use]
    pub fn resolve_baseline_for(design: &Path) -> Self {
        let mut sidecars = Self::resolve_for(design);
        sidecars.copper = None;
        sidecars
    }

    fn schematic_path(&self) -> Option<&Path> {
        self.schematic.as_deref()
    }

    fn placement_path(&self) -> Option<&Path> {
        self.placement.as_deref()
    }
}

/// The net and layer of every zone the copper sidecar brings, or `None` when
/// the export has no copper sidecar. A sidecar that cannot be read brings
/// nothing here; the merge that follows the export reports it.
fn imported_zones(sidecars: &Sidecars) -> Option<std::collections::BTreeSet<(String, String)>> {
    sidecars.copper.as_deref().map(|path| {
        crate::copper::CopperSidecar::load(path).map_or_default(|copper| copper.poured())
    })
}

const UNSTITCHED_PAD_CODE: &str = "W-SYNTH-PLANE-001";

/// A warning naming the plane pads the export found no room to stitch.
fn unstitched_diagnostic(
    board: &Board,
    pads: &[pcb::PlaneFanoutError],
) -> Option<synth_diagnostics::Diagnostic> {
    use std::fmt::Write as _;
    const SHOWN: usize = 3;
    if pads.is_empty() {
        return None;
    }
    let mut detail = pads
        .iter()
        .take(SHOWN)
        .map(|pad| format!("net `{}`: {}", pad.net, pad.detail))
        .collect::<Vec<_>>()
        .join("; ");
    if pads.len() > SHOWN {
        let _ = write!(detail, "; and {} more", pads.len() - SHOWN);
    }
    Some(
        synth_diagnostics::DiagnosticBuilder::new(
            UNSTITCHED_PAD_CODE,
            synth_diagnostics::Severity::Warning,
            "plane pad left for the router",
        )
        .location(synth_diagnostics::Location::from_span(
            board.name.clone(),
            board.source_span,
        ))
        .message(format!(
            "{} pad(s) of a declared plane have no room for a stitching via, so the router has \
             to connect them: {detail}",
            pads.len()
        ))
        .expected("a stitching via beside every surface pad of a declared plane")
        .found(format!("{} pad(s) without one", pads.len()))
        .explanation_url(format!("synth.docs/diagnostics/{UNSTITCHED_PAD_CODE}"))
        .build(),
    )
}

/// [`export`] honouring a single **schematic** layout sidecar (sheet
/// millimetres).
///
/// The path is treated as schematic-only: feeding board-millimetre
/// coordinates to the sheet is the failure this crate's two-namespace split
/// exists to prevent, so a lone path is never guessed to be a placement
/// sidecar. Pass [`Sidecars::placement`] explicitly when footprints must be
/// overridden too — [`export_with_sidecars`] is the form that can express
/// both. DSL `placement_hint`s declared on components are honoured inside
/// the placer itself and need no plumbing here.
///
/// # Errors
/// Same as [`export`].
pub fn export_with_sidecar(
    board: &Board,
    out_dir: &Path,
    sidecar: Option<&Path>,
) -> Result<ExportResult, ExportError> {
    export_with_sidecars(
        board,
        out_dir,
        &Sidecars {
            schematic: sidecar.map(Path::to_path_buf),
            placement: None,

            copper: None,
        },
        false,
    )
}

/// [`export`] applying both layout-override namespaces independently.
///
/// # Errors
/// Same as [`export`].
pub fn export_with_sidecars(
    board: &Board,
    out_dir: &Path,
    sidecars: &Sidecars,
    pnp: bool,
) -> Result<ExportResult, ExportError> {
    export_with_sidecars_and_routing_order(board, out_dir, sidecars, None, pnp)
}

/// [`export_with_sidecars`] with the default placement selection, even when
/// the `SYNTH_PLACE_REPLACE` seam is enabled.
///
/// The routed-result gate uses this for its fallback: it needs the exact
/// production placement without mutating the process environment.
///
/// # Errors
/// Same as [`export`].
pub fn export_with_sidecars_default(
    board: &Board,
    out_dir: &Path,
    sidecars: &Sidecars,
    pnp: bool,
) -> Result<ExportResult, ExportError> {
    export_inner(board, out_dir, sidecars, None, false, pnp)
}

/// Export with an optional agent-selected routing order, honouring a single
/// **schematic** layout sidecar.
///
/// The route used for export must be the same route that the MCP gate
/// inspected; silently recomputing with the default order can discard a
/// successful recovery pass and produce a different PCB artifact. See
/// [`export_with_sidecar`] for why the lone path is schematic-only, and
/// [`export_with_sidecars_and_routing_order`] for the both-namespaces form.
pub fn export_with_sidecar_and_routing_order(
    board: &Board,
    out_dir: &Path,
    sidecar: Option<&Path>,
    routing_order: Option<&[String]>,
) -> Result<ExportResult, ExportError> {
    export_with_sidecars_and_routing_order(
        board,
        out_dir,
        &Sidecars {
            schematic: sidecar.map(Path::to_path_buf),
            placement: None,

            copper: None,
        },
        routing_order,
        false,
    )
}

/// [`export_with_sidecars_and_routing_order`] with both namespaces resolved
/// from a `.synth` design path.
///
/// # Errors
/// Same as [`export`].
pub fn export_for_design(
    board: &Board,
    out_dir: &Path,
    design: &Path,
    routing_order: Option<&[String]>,
) -> Result<ExportResult, ExportError> {
    let sidecars = Sidecars::resolve_baseline_for(design);
    export_with_sidecars_and_routing_order(board, out_dir, &sidecars, routing_order, false)
}

/// [`export`] applying both layout-override namespaces independently.
///
/// `routing_order` is accepted for source compatibility with callers that
/// still pass it and is deliberately not used. It selected the order in
/// which Synth's own router attempted nets, and that router no longer runs
/// on the export path: copper comes from an external engine, which chooses
/// its own order from the board it is given. The parameter stays so that an
/// MCP client sending it is not rejected; anything that wants a specific
/// net order says so to the router, not to the exporter.
pub fn export_with_sidecars_and_routing_order(
    board: &Board,
    out_dir: &Path,
    sidecars: &Sidecars,
    routing_order: Option<&[String]>,
    pnp: bool,
) -> Result<ExportResult, ExportError> {
    let _ = routing_order;
    export_inner(board, out_dir, sidecars, None, true, pnp)
}

/// Export using a caller-supplied placement instead of choosing one.
///
/// The place→route→re-place loop uses this: it exports and routes each
/// candidate placement to choose a winner by route quality, then asks for the
/// final export with that winner so the delivered PCB is the one that was
/// scored. Every other export goes through the normal selection.
///
/// # Errors
/// Same as [`export`].
pub fn export_with_placement(
    board: &Board,
    out_dir: &Path,
    sidecars: &Sidecars,
    placement: &synth_place::Placement,
    pnp: bool,
) -> Result<ExportResult, ExportError> {
    export_inner(board, out_dir, sidecars, Some(placement), false, pnp)
}

/// The placement [`export_with_sidecars`] would choose, without exporting.
///
/// Lets a caller read the routed board back and evaluate the placed geometry
/// against it (the routed-DRC pass), using the same placement the export wrote.
///
/// # Errors
/// [`ExportError::Placement`] when the placer finds no legal placement.
pub fn placement_for_export(
    board: &Board,
    sidecars: &Sidecars,
) -> Result<synth_place::Placement, ExportError> {
    place_for_export(board, sidecars.placement_path(), true).map_err(placement_error)
}

fn placement_error(source: synth_place::PlaceError) -> ExportError {
    match source {
        synth_place::PlaceError::Sidecar(error) => ExportError::Sidecar(error),
        source => ExportError::Placement { source },
    }
}

/// Candidate placements for a caller that can route and wants to choose.
///
/// A superset of what [`export_with_sidecars`] itself chooses among: the
/// export's own winner, a spread of placement-margin variants, and the
/// unspaced/spaced analytical seeds, so a place→route→re-place loop has
/// genuinely different arrangements to route. Ordered deterministically,
/// duplicates removed. The first entry is the export's route-free winner
/// ([`placement_for_export`]); it leads so an equal route keeps the smaller
/// board.
///
/// # Errors
/// [`ExportError::Placement`] when the placer finds no legal placement.
///
/// # Panics
/// Panics only when every solver pass returned but none recorded an error,
/// which would be a programming error in the candidate loop.
pub fn placement_candidates(
    board: &Board,
    sidecars: &Sidecars,
) -> Result<Vec<synth_place::Placement>, ExportError> {
    let margins = [relative_margin(-1.0), relative_margin(1.0)];
    let mut candidates = Vec::new();
    let mut first_error = None;
    // Every candidate is seated as the export seats its own, so the one the
    // router picks ships with its connectors where the route-free export would
    // put them.
    let fixed = sidecar_parts(board, sidecars.placement_path()).map_err(ExportError::Sidecar)?;
    let seated = |mut placement: synth_place::Placement| {
        synth_place::floorplan::seat_connectors(board, &mut placement, &fixed);
        placement
    };
    // The export winner is the smallest placement the route-free path would
    // ship. Offer it to the router first: if routing ties, the smaller board
    // wins instead of a route-loop-only arrangement the export never saw.
    match place_for_export_default(board, sidecars.placement_path()) {
        Ok(export) => candidates.push(seated(export)),
        Err(error) => {
            eprintln!("warning: export winner solve failed: {error}");
            first_error = Some(error);
        }
    }
    for (_source, candidate) in place_candidates_with_margins(
        board,
        sidecars.placement_path(),
        &margins,
        &[1, 2],
        true,
        true,
    )
    .map_err(placement_error)?
    {
        let candidate = seated(candidate);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        return Err(placement_error(
            first_error.expect("a failed solve records its error"),
        ));
    }
    Ok(candidates)
}

/// Placements after the interior repack pass, for the route A/B only.
///
/// Not used by the export path. The pass is experimental until the four-board
/// route A/B shows unrouted nets do not regress.
///
/// # Errors
/// [`ExportError::Placement`] when the placer finds no legal placement.
pub fn repacked_placement_candidates(
    board: &Board,
    sidecars: &Sidecars,
) -> Result<Vec<synth_place::Placement>, ExportError> {
    let frozen = sidecar_parts(board, sidecars.placement_path()).map_err(ExportError::Sidecar)?;
    let hard_pinned =
        hard_pinned_parts(board, sidecars.placement_path()).map_err(ExportError::Sidecar)?;
    let candidates = placement_candidates(board, sidecars)?;
    let mut repacked = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let mut candidate = synth_place::repack_interior(board, candidate, &frozen);
        synth_place::finish_outline_pinned(board, &mut candidate, &hard_pinned);
        synth_place::floorplan::seat_connectors(board, &mut candidate, &frozen);
        if !repacked.contains(&candidate) {
            repacked.push(candidate);
        }
    }
    Ok(repacked)
}

/// Build a placement directly from every absolute entry in the placement
/// sidecar. No solver runs: the caller has already decided where every part
/// goes. The outline is the board envelope the sidecar was written against;
/// `None` when neither the design nor the sidecar gives one, because an edge
/// still has to be fitted round the parts and that is the placer's work.
fn placement_from_sidecar(
    board: &Board,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) -> Option<synth_place::Placement> {
    let board_outline = sidecar_envelope(board, sidecar)?;
    let mut components = Vec::with_capacity(board.components.len());
    for comp in &board.components {
        let sc = sidecar.components.get(&comp.refdes)?;
        if sc.relative_to.is_some() {
            return None;
        }
        let rotation = match sc.rotation {
            synth_layout::Rotation::Zero => Rotation::Zero,
            synth_layout::Rotation::Ninety => Rotation::Ninety,
            synth_layout::Rotation::OneEighty => Rotation::OneEighty,
            synth_layout::Rotation::TwoSeventy => Rotation::TwoSeventy,
        };
        let layer = synth_place::sidecar_layer(comp, sc.layer.as_deref());
        // The sidecar's x/y is the footprint origin (KiCad's `at`), the same
        // space `apply_sidecar_overrides` reads; a placement holds the
        // courtyard centre. Storing the origin as the centre shifted every
        // part whose origin is off its centre (a pin-1 origin header, a
        // radial capacitor) by that offset.
        components.push(synth_place::ComponentPlacement {
            id: comp.id,
            center: synth_place::courtyard_center_from_origin_on_layer(
                comp.part.as_ref(),
                Point::new(mm_to_nm(sc.x), mm_to_nm(sc.y)),
                rotation,
                layer,
            ),
            rotation,
            layer,
        });
    }
    Some(synth_place::Placement {
        board_outline,
        components,
    })
}

/// The placement a sidecar fixes, when it decides where every part goes and
/// what the board's edge is: the board as imported, or as placed exactly by
/// hand. `None` when anything is left for the placer.
#[must_use]
pub fn fixed_placement(
    board: &Board,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) -> Option<synth_place::Placement> {
    placement_from_sidecar(board, sidecar)
}

/// Whether the placement sidecar decides where every part goes and what the
/// board's edge is. Nothing is left to place then: every export of the design
/// is the same board.
#[must_use]
pub fn placement_is_fixed(board: &Board, sidecars: &Sidecars) -> bool {
    sidecars
        .placement_path()
        .and_then(|path| {
            synth_layout::sidecar::SidecarLayout::load_from_file(path)
                .ok()
                .flatten()
        })
        .is_some_and(|sidecar| placement_from_sidecar(board, &sidecar).is_some())
}

/// The outline polygon the PCB is drawn with, in path order: the placement
/// sidecar's `[[outline]]` when it carries one (the exact-placement and
/// import flows; their coordinates are the board's own), else the shape the
/// design itself declares (`outline circle 25mm`, `outline polygon ...`),
/// else empty — the fitted rectangle from the placement.
fn effective_outline_points(
    board: &Board,
    sidecar: Option<&synth_layout::sidecar::SidecarLayout>,
) -> Vec<synth_layout::sidecar::SidecarPoint> {
    if let Some(points) = sidecar.filter(|s| !s.outline.is_empty()) {
        return points.outline.clone();
    }
    board
        .outline
        .as_ref()
        .and_then(synth_ir::BoardOutline::outline_points_mm)
        .map_or_default(|points| {
            points
                .into_iter()
                .map(|(x, y)| synth_layout::sidecar::SidecarPoint { x, y })
                .collect()
        })
}

/// The board envelope for a sidecar-driven placement: the declared `outline`
/// first, then the extent of the sidecar's outline polygon. `None` without
/// either: the extent of the part centres would leave the parts at the rim
/// hanging over the edge.
fn sidecar_envelope(board: &Board, sidecar: &synth_layout::sidecar::SidecarLayout) -> Option<Rect> {
    if let Some(outline) = board.outline.as_ref() {
        return Some(Rect::new(
            Point::new(0, 0),
            Point::new(outline.width.0, outline.height.0),
        ));
    }
    let points: Vec<Point> = sidecar
        .outline
        .iter()
        .map(|p| Point::new(mm_to_nm(p.x), mm_to_nm(p.y)))
        .collect();
    let min_x = points.iter().map(|p| p.x_nm).min()?;
    let min_y = points.iter().map(|p| p.y_nm).min()?;
    let max_x = points.iter().map(|p| p.x_nm).max()?;
    let max_y = points.iter().map(|p| p.y_nm).max()?;
    Some(Rect::new(
        Point::new(min_x, min_y),
        Point::new(max_x, max_y),
    ))
}

/// Write the PCB-side artifacts only: project, DRC rules, `.kicad_pcb` and
/// BOM, plus PnP when `pnp` is true. The schematic layout and `.kicad_sch`
/// are skipped, so a board whose schematic layout is slow can still produce
/// the copper and the fabrication-side files.
///
/// The `.kicad_pro` carries the board's DRC settings but no sheet list; the
/// PCB opens standalone. `schematic_path` and `library_path` are returned for
/// API compatibility and are not written.
///
/// # Errors
/// Same I/O and placement-file errors as [`export`].
pub fn export_pcb_only(
    board: &Board,
    out_dir: &Path,
    sidecars: &Sidecars,
    pnp: bool,
) -> Result<ExportResult, ExportError> {
    let placement_sidecar = match sidecars.placement_path() {
        Some(path) => synth_layout::sidecar::SidecarLayout::load_from_file(path)?,
        None => None,
    };
    std::fs::create_dir_all(out_dir).map_err(|source| ExportError::CreateDir {
        path: out_dir.to_path_buf(),
        source,
    })?;

    let stem = sanitize_filename(&board.name);
    let project_path = out_dir.join(format!("{stem}.kicad_pro"));
    let schematic_path = out_dir.join(format!("{stem}.kicad_sch"));
    let library_path = out_dir.join(format!("{stem}.kicad_sym"));
    let pcb_path = out_dir.join(format!("{stem}.kicad_pcb"));
    let bom_path = out_dir.join("bom.csv");
    let project_namespace = uuid_v5::project_namespace(&board.name);

    let project_doc = json!({
        "board": design_settings(board),
        "boards": [],
        "meta": {
            "filename": format!("{stem}.kicad_pro"),
            "version": 3,
            "uuid": project_namespace.to_string(),
        },
        // The classes carry the clearances and widths the router and
        // `kicad-cli pcb drc` must agree on. There is no schematic layout on
        // this path, but the classes come from the board, not the sheets.
        "net_settings": build_net_settings(board, std::iter::empty()),
        "schematic": {
            "annotate_start_num": 0,
            "drawing": {},
            "variants": [],
        },
        "sheets": [[
            uuid_v5::derive_entity_uuid(&project_namespace, "sheet", "root").to_string(),
            "",
        ]],
    });
    write_file(
        &project_path,
        &serde_json::to_string_pretty(&project_doc)
            .map_err(|source| ExportError::SerializeProject { source })?,
    )?;
    write_file(
        &out_dir.join(format!("{stem}.kicad_dru")),
        &design_rules(&manufacturer_profile(board), board),
    )?;

    let mut warnings: Vec<synth_diagnostics::Diagnostic> = Vec::new();
    let placement = if let Some(placement) = placement_sidecar
        .as_ref()
        .and_then(|sidecar| placement_from_sidecar(board, sidecar))
    {
        placement
    } else {
        let (placement, placement_warnings) =
            place_for_export_warned(board, sidecars.placement_path(), true)
                .map_err(placement_error)?;
        warnings.extend(placement_warnings);
        placement
    };
    validate_export_keepouts(board, &placement)?;
    // Written again now the parts are placed: the courtyards of components
    // overlaid as alternatives are meant to overlap.
    let overlaid = overlaid_alternative_rules(&pcb::overlaid_alternatives(board, &placement));
    if !overlaid.is_empty() {
        write_file(
            &out_dir.join(format!("{stem}.kicad_dru")),
            &(design_rules(&manufacturer_profile(board), board) + &overlaid),
        )?;
    }
    warnings.extend(synth_place::far_support_part_diagnostic(
        board,
        &placement,
        &board.name,
    ));
    let (label_overrides, fixed_vias) = placement_sidecar
        .as_ref()
        .map_or_default(|sidecar| (sidecar.labels.clone(), sidecar.vias.clone()));
    let outline = effective_outline_points(board, placement_sidecar.as_ref());
    let built = pcb::build_pcb_with(
        board,
        &placement,
        &synth_pcb::Routing::default(),
        &project_namespace,
        &label_overrides,
        &fixed_vias,
        &outline,
        imported_zones(sidecars).as_ref(),
    )
    .map_err(|error| match error {
        pcb::PcbBuildError::PlaneFanout(e) => ExportError::PlaneFanout {
            net: e.net,
            detail: e.detail,
        },
        pcb::PcbBuildError::Keepout(e) => ExportError::Keepout {
            name: e.name,
            detail: e.detail,
        },
        pcb::PcbBuildError::UnsupportedLayers(count) => ExportError::UnsupportedLayers { count },
    })?;
    warnings.extend(unstitched_diagnostic(board, &built.unstitched));
    let pcb_text = built.pcb.to_string_pretty();
    let pcb_text = add_fan_outs(
        &out_dir.join(format!("{stem}.kicad_dru")),
        pcb_text,
        board,
        &project_namespace,
    )?;
    write_file(&pcb_path, &pcb_text)?;

    write_file(&bom_path, &bom::build_bom_csv(board))?;
    for variant in &board.variants {
        let variant_path = out_dir.join(format!("bom.{}.csv", sanitize_filename(&variant.name)));
        write_file(
            &variant_path,
            &bom::build_bom_csv_for_variant(board, variant),
        )?;
    }
    write_pnp_file(out_dir, board, &placement, pnp)?;

    Ok(ExportResult {
        out_dir: out_dir.to_path_buf(),
        project_path,
        schematic_path,
        library_path,
        pcb_path,
        bom_path,
        warnings,
    })
}

fn export_inner(
    board: &Board,
    out_dir: &Path,
    sidecars: &Sidecars,
    placement_override: Option<&synth_place::Placement>,
    allow_replace: bool,
    pnp: bool,
) -> Result<ExportResult, ExportError> {
    // Validate both sidecars before creating any output file.
    let placement_sidecar = match sidecars.placement_path() {
        Some(path) => synth_layout::sidecar::SidecarLayout::load_from_file(path)?,
        None => None,
    };
    let global_layout = synth_layout::layout_with_sidecar(board, sidecars.schematic_path())?;
    std::fs::create_dir_all(out_dir).map_err(|source| ExportError::CreateDir {
        path: out_dir.to_path_buf(),
        source,
    })?;

    let stem = sanitize_filename(&board.name);
    let project_path = out_dir.join(format!("{stem}.kicad_pro"));
    let schematic_path = out_dir.join(format!("{stem}.kicad_sch"));
    let library_path = out_dir.join(format!("{stem}.kicad_sym"));
    let pcb_path = out_dir.join(format!("{stem}.kicad_pcb"));
    let bom_path = out_dir.join("bom.csv");

    // Layout first: the sheet plan (§P26) decides whether the
    // schematic exports as one file (small boards, byte-identical to
    // before) or one file per sheet boundary (large boards only).
    // The project file below lists every sheet, so it comes after.
    let group_boxes = global_layout.group_boxes.clone();
    let sheets =
        synth_layout::sheets::layout_sheets(board, global_layout, sidecars.schematic_path());
    let project_namespace = uuid_v5::project_namespace(&board.name);
    // Project file (.kicad_pro): minimal JSON. KiCad fills in the
    // rest on first open; the deterministic root keeps diffs stable.
    // Multi-sheet exports list every sub-sheet (uuid + file) after
    // the root entry; single-sheet keeps the historic one-entry list
    // byte for byte.
    let mut sheet_entries = vec![vec![
        uuid_v5::derive_entity_uuid(&project_namespace, "sheet", "root").to_string(),
        String::new(),
    ]];
    if sheets.len() > 1 {
        for (_, uuid, file) in crate::multisheet::sheet_files(&stem, &project_namespace, &sheets) {
            sheet_entries.push(vec![uuid.to_string(), file]);
        }
    }
    // Design variants (KiCad 10): the project file carries the variant
    // *names* (with optional descriptions); the per-symbol population
    // overrides live in the schematic's `(variant …)` blocks. KiCad
    // always writes the array, empty when there are no variants.
    let variant_entries: Vec<serde_json::Value> = board
        .variants
        .iter()
        .map(|v| {
            let mut entry = json!({ "name": v.name });
            if let Some(desc) = &v.description {
                entry["description"] = json!(desc);
            }
            entry
        })
        .collect();
    // Net-class colours (schematic-quality plan Phase B1): KiCad reads
    // `net_settings` and colours wires *and* labels by class
    // automatically, so the encoding survives user edits and shows in
    // the netlist UI — unlike per-wire `(stroke (color …))`.
    // Across every sheet: a net's power symbol or label may live on
    // any page, and the project file is board-wide.
    let net_settings = build_net_settings(board, sheets.iter().map(|s| &s.layout));
    let project_doc = json!({
        // Every minimum the board's manufacturer profile carries, so
        // native DRC, the external router, and Synth's own validation all
        // read the same contract. See `design_settings`.
        "board": design_settings(board),
        "boards": [],
        "meta": {
            "filename": format!("{stem}.kicad_pro"),
            "version": 3,
            "uuid": project_namespace.to_string(),
        },
        "net_settings": net_settings,
        "schematic": {
            "annotate_start_num": 0,
            "drawing": {},
            "variants": variant_entries,
        },
        "sheets": sheet_entries,
    });
    let project_text = serde_json::to_string_pretty(&project_doc)
        .map_err(|source| ExportError::SerializeProject { source })?;
    write_file(&project_path, &project_text)?;
    write_file(
        &out_dir.join(format!("{stem}.kicad_dru")),
        &design_rules(&manufacturer_profile(board), board),
    )?;

    // Library file (.kicad_sym): self-contained symbol library
    // covering every part referenced by the IR plus the
    // power-flag symbols (`synth:GND`, `synth:VBUS`, ...) used by
    // the schematic.
    // Project-local `sym-lib-table` mapping the `synth` nickname to
    // the exported `.kicad_sym`. Without this, KiCad's ERC emits a
    // `lib_symbol_issues` warning on every `(lib_id "synth:...")`
    // instance ("The current configuration does not include the
    // symbol library 'synth'") because `synth` isn't in the global
    // sym-lib-table. A table file next to the project makes the
    // referenced library resolvable.
    let sym_table = format!(
        "(sym_lib_table\n  (version 7)\n  (lib\n    (name \"synth\")\n    (uri \"${{KIPRJMOD}}/{stem}.kicad_sym\")\n    (type \"KiCad\")\n    (options \"\")\n    (descr \"Synth synthesized symbol library\")\n  )\n)\n"
    );
    let sym_table_path = out_dir.join("sym-lib-table");
    write_file(&sym_table_path, &sym_table)?;

    // Materialize a real `.kicad_mod` for every part that has no
    // bundled/user footprint — same pad geometry `build_pcb` embeds
    // inline for these parts, but written to disk under
    // `<stem>.pretty/` so the "synth" nickname below actually
    // resolves. Mirrors the `sym-lib-table` trick just above: without
    // a file-backed library entry, `kicad-cli pcb drc` flags
    // `lib_footprint_issues` on every embedded `(footprint
    // "synth:<id>" ...)` instance even though its geometry is fine.
    let mut synth_generated = false;
    let mut seen_parts: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let pretty_dir = out_dir.join(format!("{stem}.pretty"));
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if part.kicad_footprint.is_some() || !seen_parts.insert(part.id.as_str().to_string()) {
            continue;
        }
        let lib_id = format!("synth:{}", part.id);
        if synth_layout::kicad_footprint_loader::inline_body(&lib_id).is_some() {
            continue;
        }
        let Some(module) = pcb::build_synthesized_footprint_module(part, &lib_id) else {
            continue;
        };
        if !synth_generated {
            std::fs::create_dir_all(&pretty_dir).map_err(|source| ExportError::CreateDir {
                path: pretty_dir.clone(),
                source,
            })?;
            synth_generated = true;
        }
        let mod_path = pretty_dir.join(format!("{}.kicad_mod", part.id));
        write_file(&mod_path, &module.to_string_pretty())?;
    }

    // Project-local `fp-lib-table` registering Tier-2 user footprints (Phase
    // 15, R15.4) and the synthesized-fallback library above, so inlined
    // `(footprint "lib:name")` references resolve. Without this, KiCad's DRC
    // emits `lib_footprint_issues` ("The current configuration does not
    // include the footprint library 'lib'") because the directory backing
    // the lib_id isn't in the global fp-lib-table. The inline geometry
    // already matches the registered library (it is generated from the
    // same `.kicad_mod`), so KiCad reports no `lib_footprint_mismatch`.
    let user_libs = synth_layout::kicad_footprint_loader::user_footprint_libs();
    if !user_libs.is_empty() || synth_generated {
        use std::fmt::Write as _;
        let mut lib_entries = String::new();
        for (name, path) in &user_libs {
            let abs = path
                .canonicalize()
                .unwrap_or_else(|_| path.clone())
                .display()
                .to_string();
            let _ = write!(
                lib_entries,
                "  (lib (name \"{name}\")(type \"KiCad\")(uri \"{abs}\")(options \"\")(descr \"Synth Tier-2 user footprint library\")\n  )\n"
            );
        }
        if synth_generated {
            let _ = write!(
                lib_entries,
                "  (lib (name \"synth\")(type \"KiCad\")(uri \"${{KIPRJMOD}}/{stem}.pretty\")(options \"\")(descr \"Synth synthesized footprint library\")\n  )\n"
            );
        }
        let fp_table = format!("(fp_lib_table\n  (version 7)\n{lib_entries})\n");
        let fp_table_path = out_dir.join("fp-lib-table");
        write_file(&fp_table_path, &fp_table)?;
    }

    // Schematic file(s). The symbol library is built from the same
    // override-aware layout the schematic consumes so both files
    // agree on positions and power-flag label sets. One `.kicad_sch`
    // for small boards (§P26 splits large splittable boards only, so
    // this path stays byte-identical); one file per sheet otherwise.
    let mut warnings: Vec<synth_diagnostics::Diagnostic> = Vec::new();
    let library_text =
        symbol_lib::build_library(board, &library_layout(&sheets)).to_string_pretty();
    write_file(&library_path, &library_text)?;
    if sheets.len() == 1 {
        let (schematic, sheet_warnings) = schematic::build_schematic_from_layout_with_warnings(
            board,
            &project_namespace,
            &sheets[0].layout,
        );
        warnings.extend(sheet_warnings);
        let schematic_text = schematic.to_string_pretty();
        write_file(&schematic_path, &schematic_text)?;
        write_group_boxes(&out_dir.join(format!("{stem}.groups.json")), &group_boxes)?;
    } else {
        crate::multisheet::export_sheets(
            board,
            out_dir,
            &stem,
            &project_namespace,
            sheets,
            &mut warnings,
        )?;
    }

    // PCB file (.kicad_pcb). Export must serialize the same deterministic
    // placement/routing candidate that the route and DRC tools inspect.
    // Additional export-only repair iterations used to silently select a
    // different placement, making routing feedback and the delivered PCB
    // disagree. Repair/retry belongs to the agent loop; export is a
    // serialization boundary.
    let placement = if let Some(placement) = placement_override {
        placement.clone()
    } else {
        let (placement, placement_warnings) =
            place_for_export_warned(board, sidecars.placement_path(), allow_replace)
                .map_err(placement_error)?;
        warnings.extend(placement_warnings);
        placement
    };
    validate_export_keepouts(board, &placement)?;
    // Written again now the parts are placed: the courtyards of components
    // overlaid as alternatives are meant to overlap.
    let overlaid = overlaid_alternative_rules(&pcb::overlaid_alternatives(board, &placement));
    if !overlaid.is_empty() {
        write_file(
            &out_dir.join(format!("{stem}.kicad_dru")),
            &(design_rules(&manufacturer_profile(board), board) + &overlaid),
        )?;
    }
    warnings.extend(synth_place::far_support_part_diagnostic(
        board,
        &placement,
        &board.name,
    ));
    let fitness_path = out_dir.join(format!("{stem}.fitness.json"));
    if std::env::var_os("SYNTH_EXPORT_FITNESS").is_some() {
        let report = synth_place::fitness(board, &placement);
        let mut value = serde_json::to_value(&report)
            .map_err(|source| ExportError::SerializeFitness { source })?;
        value["schema_version"] = serde_json::json!("1");
        let text = serde_json::to_string_pretty(&value)
            .map_err(|source| ExportError::SerializeFitness { source })?;
        // The report is diagnostic; a write failure must not lose the PCB.
        if let Err(error) = write_file(&fitness_path, &text) {
            eprintln!(
                "warning: could not write {}: {error}",
                fitness_path.display()
            );
        }
    } else {
        // A previous run's report must not masquerade as this export's.
        let _ = std::fs::remove_file(&fitness_path);
    }
    // The export is the un-routed baseline. Copper is generated by an
    // external router, which reads this file and writes its own candidate
    // back; Synth does not synthesize traces here, so nothing downstream
    // can mistake them for router output.
    let (label_overrides, fixed_vias) = placement_sidecar
        .as_ref()
        .map_or_default(|sidecar| (sidecar.labels.clone(), sidecar.vias.clone()));
    let outline = effective_outline_points(board, placement_sidecar.as_ref());
    let built = pcb::build_pcb_with(
        board,
        &placement,
        &synth_pcb::Routing::default(),
        &project_namespace,
        &label_overrides,
        &fixed_vias,
        &outline,
        imported_zones(sidecars).as_ref(),
    )
    .map_err(|error| match error {
        pcb::PcbBuildError::PlaneFanout(e) => ExportError::PlaneFanout {
            net: e.net,
            detail: e.detail,
        },
        pcb::PcbBuildError::Keepout(e) => ExportError::Keepout {
            name: e.name,
            detail: e.detail,
        },
        pcb::PcbBuildError::UnsupportedLayers(count) => ExportError::UnsupportedLayers { count },
    })?;
    warnings.extend(unstitched_diagnostic(board, &built.unstitched));
    let pcb_text = built.pcb.to_string_pretty();
    let pcb_text = add_fan_outs(
        &out_dir.join(format!("{stem}.kicad_dru")),
        pcb_text,
        board,
        &project_namespace,
    )?;
    write_file(&pcb_path, &pcb_text)?;

    // BOM CSV.
    let bom_text = bom::build_bom_csv(board);
    write_file(&bom_path, &bom_text)?;
    // One BOM per declared variant: same columns, with the variant's
    // do-not-populate overrides applied. `bom.csv` stays the base build.
    for variant in &board.variants {
        let variant_path = out_dir.join(format!("bom.{}.csv", sanitize_filename(&variant.name)));
        let variant_text = bom::build_bom_csv_for_variant(board, variant);
        write_file(&variant_path, &variant_text)?;
    }

    write_pnp_file(out_dir, board, &placement, pnp)?;

    Ok(ExportResult {
        out_dir: out_dir.to_path_buf(),
        project_path,
        schematic_path,
        library_path,
        pcb_path,
        bom_path,
        warnings,
    })
}

/// Paths written by [`export_schematic_only`].
#[derive(Debug, Clone)]
pub struct SchematicExportResult {
    pub out_dir: PathBuf,
    pub project_path: PathBuf,
    pub schematic_path: PathBuf,
    pub library_path: PathBuf,
    /// Number of schematic sheets written: 1 unless a large splittable board
    /// took the §P26 multi-sheet path.
    pub sheet_count: usize,
    /// Warnings the schematic builder raised while writing the files.
    pub warnings: Vec<synth_diagnostics::Diagnostic>,
}

/// Write only the schematic-side artifacts — project, symbol library,
/// `sym-lib-table`, and the `.kicad_sch` (or per-sheet files) — without
/// placing, routing, or emitting the PCB.
///
/// This exists for the visual-feedback loop: `kicad-cli sch export svg` needs
/// a real `.kicad_sch`, but a schematic review has no use for a routed board,
/// and running the PCB placer/router on every render would make the loop
/// needlessly slow. The output is byte-identical to the schematic-side files
/// [`export_with_sidecar_and_routing_order`] writes for the same board; a
/// test pins the two together.
///
/// # Errors
/// Same I/O and placement-file errors as [`export`].
pub fn export_schematic_only(
    board: &Board,
    out_dir: &Path,
    schematic_sidecar: Option<&Path>,
) -> Result<SchematicExportResult, ExportError> {
    std::fs::create_dir_all(out_dir).map_err(|source| ExportError::CreateDir {
        path: out_dir.to_path_buf(),
        source,
    })?;

    let stem = sanitize_filename(&board.name);
    let project_path = out_dir.join(format!("{stem}.kicad_pro"));
    let schematic_path = out_dir.join(format!("{stem}.kicad_sch"));
    let library_path = out_dir.join(format!("{stem}.kicad_sym"));

    let global_layout = synth_layout::layout_with_sidecar(board, schematic_sidecar)?;
    let group_boxes = global_layout.group_boxes.clone();
    let sheets = synth_layout::sheets::layout_sheets(board, global_layout, schematic_sidecar);
    let project_namespace = uuid_v5::project_namespace(&board.name);

    let mut sheet_entries = vec![vec![
        uuid_v5::derive_entity_uuid(&project_namespace, "sheet", "root").to_string(),
        String::new(),
    ]];
    if sheets.len() > 1 {
        for (_, uuid, file) in crate::multisheet::sheet_files(&stem, &project_namespace, &sheets) {
            sheet_entries.push(vec![uuid.to_string(), file]);
        }
    }
    let variant_entries: Vec<serde_json::Value> = board
        .variants
        .iter()
        .map(|v| {
            let mut entry = json!({ "name": v.name });
            if let Some(desc) = &v.description {
                entry["description"] = json!(desc);
            }
            entry
        })
        .collect();
    let net_settings = build_net_settings(board, sheets.iter().map(|s| &s.layout));
    let project_doc = json!({
        // Every minimum the board's manufacturer profile carries, so
        // native DRC, the external router, and Synth's own validation all
        // read the same contract. See `design_settings`.
        "board": design_settings(board),
        "boards": [],
        "meta": {
            "filename": format!("{stem}.kicad_pro"),
            "version": 3,
            "uuid": project_namespace.to_string(),
        },
        "net_settings": net_settings,
        "schematic": {
            "annotate_start_num": 0,
            "drawing": {},
            "variants": variant_entries,
        },
        "sheets": sheet_entries,
    });
    let project_text = serde_json::to_string_pretty(&project_doc)
        .map_err(|source| ExportError::SerializeProject { source })?;
    write_file(&project_path, &project_text)?;

    let sym_table = format!(
        "(sym_lib_table\n  (version 7)\n  (lib\n    (name \"synth\")\n    (uri \"${{KIPRJMOD}}/{stem}.kicad_sym\")\n    (type \"KiCad\")\n    (options \"\")\n    (descr \"Synth synthesized symbol library\")\n  )\n)\n"
    );
    write_file(&out_dir.join("sym-lib-table"), &sym_table)?;

    let library_text =
        symbol_lib::build_library(board, &library_layout(&sheets)).to_string_pretty();
    write_file(&library_path, &library_text)?;
    let mut warnings: Vec<synth_diagnostics::Diagnostic> = Vec::new();
    let sheet_count = sheets.len();
    if sheet_count == 1 {
        let (schematic, sheet_warnings) = schematic::build_schematic_from_layout_with_warnings(
            board,
            &project_namespace,
            &sheets[0].layout,
        );
        warnings.extend(sheet_warnings);
        let schematic_text = schematic.to_string_pretty();
        write_file(&schematic_path, &schematic_text)?;
        write_group_boxes(&out_dir.join(format!("{stem}.groups.json")), &group_boxes)?;
    } else {
        crate::multisheet::export_sheets(
            board,
            out_dir,
            &stem,
            &project_namespace,
            sheets,
            &mut warnings,
        )?;
    }

    Ok(SchematicExportResult {
        out_dir: out_dir.to_path_buf(),
        project_path,
        schematic_path,
        library_path,
        sheet_count,
        warnings,
    })
}

/// Write the layout's region boxes beside the schematic.
///
/// The visible outline is deduplicated across shared boundaries, so the cells
/// cannot be recovered from the drawing. The schematic-quality tool reads this
/// sidecar instead of scanning the sheet (absmach/synth#204).
fn write_group_boxes(path: &Path, boxes: &[synth_layout::GroupBox]) -> Result<(), ExportError> {
    let rows: Vec<[f64; 4]> = boxes
        .iter()
        .map(|b| [b.min_mm.0, b.min_mm.1, b.max_mm.0, b.max_mm.1])
        .collect();
    let doc = serde_json::json!({
        "schema": "synth.schematic.groups.v1",
        "boxes": rows,
    });
    let text = serde_json::to_string_pretty(&doc)
        .map_err(|source| ExportError::SerializeGroups { source })?;
    write_file(path, &text)
}

pub(crate) fn write_file(path: &Path, contents: &str) -> Result<(), ExportError> {
    std::fs::write(path, contents).map_err(|source| ExportError::Write {
        path: path.to_path_buf(),
        source,
    })
}

/// Write `pnp.csv` only when requested; otherwise remove any file left by an
/// earlier export into the same directory.
fn write_pnp_file(
    out_dir: &Path,
    board: &Board,
    placement: &synth_place::Placement,
    pnp: bool,
) -> Result<(), ExportError> {
    let path = out_dir.join("pnp.csv");
    if pnp {
        write_file(&path, &crate::pnp::build_pnp_csv(board, placement))
    } else {
        // A previous run's PnP file must not masquerade as this export's.
        let _ = std::fs::remove_file(path);
        Ok(())
    }
}

/// Map an arbitrary board name to a filesystem-safe filename stem.
/// Replaces any character outside `[A-Za-z0-9_-]` with `_`.
pub(crate) fn sanitize_filename(name: &str) -> String {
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

/// Placement for the export boundary.
///
/// Runs the same deterministic tuning the placer uses elsewhere, then
/// evaluates the agent's `placement_hint`s once against the board with
/// hints removed and keeps the relaxed candidate when it is physically
/// better. That guard is about placement legality — courtyard overlap,
/// connector orientation, silkscreen — rather than routability, because
/// the export path has no router to ask about routability. Routing
/// constraints are enforced by the external router downstream, which sees
/// the finished board and can refuse it.
fn place_for_export(
    board: &Board,
    sidecar: Option<&Path>,
    allow_replace: bool,
) -> Result<synth_place::Placement, synth_place::PlaceError> {
    place_for_export_warned(board, sidecar, allow_replace).map(|(placement, _)| placement)
}

/// [`place_for_export`] plus the warnings the placement earned: today, the
/// hard hints the fallback ladder had to relax.
fn place_for_export_warned(
    board: &Board,
    sidecar: Option<&Path>,
    allow_replace: bool,
) -> Result<(synth_place::Placement, Vec<synth_diagnostics::Diagnostic>), synth_place::PlaceError> {
    // No footprint changes while a board is being placed.
    let _footprints = synth_layout::kicad_footprint_loader::hold();
    let (mut placement, warnings) = place_unseated(board, sidecar, allow_replace)?;
    let fixed = sidecar_parts(board, sidecar).map_err(synth_place::PlaceError::Sidecar)?;
    synth_place::floorplan::seat_connectors(board, &mut placement, &fixed);
    Ok((placement, warnings))
}

/// The parts the author's placement sidecar positions.
fn sidecar_parts(
    board: &Board,
    sidecar: Option<&Path>,
) -> Result<std::collections::HashSet<synth_ir::ComponentId>, synth_layout::sidecar::SidecarError> {
    let Some(path) = sidecar.filter(|path| path.exists()) else {
        return Ok(std::collections::HashSet::new());
    };
    let Some(sidecar) = synth_layout::sidecar::SidecarLayout::load_from_file(path)? else {
        return Ok(std::collections::HashSet::new());
    };
    Ok(board
        .components
        .iter()
        .filter(|component| sidecar.components.contains_key(&component.refdes))
        .map(|component| component.id)
        .collect())
}

/// Tell the placer the escape band the board's fab rules ask for round a part
/// with many pins: one track of the board's own width and the copper clearance
/// beside it, and the copper-to-edge rule on the outer side.
fn set_escape_band(board: &Board) {
    let profile = manufacturer_profile(board);
    let clearance = synth_geometry::nm_to_mm(profile.routing_clearance_nm());
    let edge = synth_geometry::nm_to_mm(profile.min_copper_to_edge_nm);
    // Towards another part, room for one track of the board's own width
    // between the pads (Astra keeps 0.5 mm, pad to pad); towards the edge,
    // one track's lane: a pin turns along the edge, clear of its pad and of
    // Edge.Cuts. A fenced ground pin takes its via inward under the body, so
    // the lane needs no via ring.
    let track = board
        .netclasses
        .iter()
        .find(|class| class.name == "Default")
        .and_then(|class| class.trace_width)
        .map_or(0.25, synth_ir::Length::to_mm);
    synth_place::set_escape_band(synth_place::EscapeBand {
        to_part_mm: track + 2.0 * clearance,
        to_edge_mm: track + clearance + edge,
    });
}

/// The export placement before its connectors are seated on the finished edge.
fn place_unseated(
    board: &Board,
    sidecar: Option<&Path>,
    allow_replace: bool,
) -> Result<(synth_place::Placement, Vec<synth_diagnostics::Diagnostic>), synth_place::PlaceError> {
    set_escape_band(board);
    let has_sidecar = sidecar.is_some_and(Path::exists);
    let sidecar_layout = match sidecar.filter(|path| path.exists()) {
        Some(path) => synth_layout::sidecar::SidecarLayout::load_from_file(path)
            .map_err(synth_place::PlaceError::Sidecar)?,
        None => None,
    };
    let complete_imported = sidecar_layout.as_ref().is_some_and(|layout| {
        !board.components.is_empty()
            && board.components.iter().all(|component| {
                layout
                    .components
                    .get(&component.refdes)
                    .is_some_and(|entry| {
                        entry.priority == synth_layout::sidecar::OverridePriority::Hard
                            && entry.relative_to.is_none()
                            && entry.source == synth_layout::sidecar::OverrideSource::Imported
                    })
            })
    });
    // A complete imported layout is a transcription: every position is in the
    // sidecar, so no placer runs. This is deterministic, needs no route budget,
    // and skips the seeded solver that cannot pack some dense boards. A partial
    // sidecar still goes through the sidecar-aware solver, so its unpinned
    // parts keep the solver's arrangement. The export's keepout check and the
    // DRC still judge the transcribed positions.
    //
    // A board without an outline of its own gets one around its parts. Judging
    // a finished board comes this way, and no size is too large for that.
    if complete_imported && let Some(layout) = sidecar_layout.as_ref() {
        let corner = board
            .outline
            .as_ref()
            .map_or(Point::new(0, 0), |o| Point::new(o.width.0, o.height.0));
        let mut placement = synth_place::Placement {
            board_outline: Rect::new(Point::new(0, 0), corner),
            components: board
                .components
                .iter()
                .map(|component| synth_place::ComponentPlacement {
                    id: component.id,
                    center: Point::new(0, 0),
                    rotation: Rotation::Zero,
                    layer: synth_geometry::Layer::Top,
                })
                .collect(),
        };
        synth_place::apply_sidecar_overrides(board, &mut placement, layout);
        if board.outline.is_none() {
            let margin = synth_place::tight_edge_margin_mm(board);
            synth_place::fit_outline_with_margin_mm(board, &mut placement, margin);
        }
        return Ok((placement, Vec::new()));
    }
    // Local experiment seam for the RePlAce params loop; production never sets
    // it. The route-free export still validates and fits the outline below.
    if allow_replace && synth_place::replace_enabled() && !has_sidecar {
        match synth_place::place_with_replace_warned(board) {
            Ok((mut placement, false, warnings)) => {
                // Match the export candidate set: fit the tight rim before the
                // PCB is serialized, or the score compares different outlines.
                // A declared outline is the author's board and is never refit;
                // with a spacing, `finish_outline` only holds it.
                if board.outline.is_none() || board.placement_spacing_nm.is_some() {
                    synth_place::finish_outline(board, &mut placement);
                }
                synth_place::finish_layout(board, &mut placement);
                return Ok((placement, warnings));
            }
            // The solver already named its reason; its sweep is not the
            // export's default placement, so take that path below.
            Ok((_, true, _)) => {}
            Err(error) => {
                eprintln!("REPLACE fallback: {error}; using the default export placement");
            }
        }
    }
    match place_for_export_default_warned(board, sidecar) {
        Ok(result) => Ok(result),
        // The sidecar-aware placer seeds the solver with the pinned parts. On
        // a dense board that seed can be unplaceable even though the tuned
        // placement packs the same source. Run the tuned pass and move the
        // sidecar's parts onto its result, so a sidecar pins parts instead of
        // disabling the only placer that can place the board.
        Err(error) if allow_replace && synth_place::replace_enabled() && has_sidecar => {
            match synth_place::place_with_replace_warned(board) {
                Ok((mut placement, false, warnings)) => {
                    synth_place::finish_outline(board, &mut placement);
                    synth_place::finish_layout(board, &mut placement);
                    if let Some(layout) = sidecar_layout.as_ref() {
                        synth_place::apply_sidecar_overrides(board, &mut placement, layout);
                    }
                    eprintln!(
                        "REPLACE fallback: the sidecar placement failed ({error}); \
                         used the tuned placement with the sidecar applied after it"
                    );
                    Ok((placement, warnings))
                }
                Ok((_, true, _)) => Err(error),
                Err(replace_error) => {
                    eprintln!(
                        "REPLACE fallback: {replace_error}; the sidecar placement failed ({error})"
                    );
                    Err(error)
                }
            }
        }
        Err(error) => Err(error),
    }
}

/// The export's own route-free winner, ignoring the RePlAce seam.
fn place_for_export_default(
    board: &Board,
    sidecar: Option<&Path>,
) -> Result<synth_place::Placement, synth_place::PlaceError> {
    place_for_export_default_warned(board, sidecar).map(|(placement, _)| placement)
}

/// The parts a hard sidecar entry fixes: the tuned layout passes must leave
/// them exactly where the author put them.
fn hard_pinned_parts(
    board: &Board,
    sidecar: Option<&Path>,
) -> Result<std::collections::HashSet<synth_ir::ComponentId>, synth_layout::sidecar::SidecarError> {
    let Some(path) = sidecar.filter(|path| path.exists()) else {
        return Ok(std::collections::HashSet::new());
    };
    let Some(layout) = synth_layout::sidecar::SidecarLayout::load_from_file(path)? else {
        return Ok(std::collections::HashSet::new());
    };
    Ok(board
        .components
        .iter()
        .filter(|component| {
            layout
                .components
                .get(&component.refdes)
                .is_some_and(|entry| {
                    entry.priority == synth_layout::sidecar::OverridePriority::Hard
                })
        })
        .map(|component| component.id)
        .collect())
}

fn place_for_export_default_warned(
    board: &Board,
    sidecar: Option<&Path>,
) -> Result<(synth_place::Placement, Vec<synth_diagnostics::Diagnostic>), synth_place::PlaceError> {
    set_escape_band(board);
    let has_sidecar = sidecar.is_some_and(Path::exists);
    // An auto-sized board without an author's floorplan is the margin/seed
    // sweep. The rules do the same work for every candidate, so generate the
    // candidates without them, choose with the same key, and finish the winner
    // once. Finishing a second candidate (the hinted one) was tested: it won
    // FPV on area but left its USB 0.73 mm off the edge midpoint, past the
    // judge's 0.5 mm limit, because placement_key does not score the rules'
    // centring. One finish keeps the arrangement the key already chose.
    let finish_after = board.outline.is_none() && !has_sidecar;
    let candidates = place_candidates(board, sidecar, !finish_after);
    let candidates = match candidates {
        Ok(candidates) if !candidates.is_empty() => candidates,
        // The candidate sweep failing used to end the export. The legal
        // ladder is the fallback, and it costs nothing on a board the sweep
        // already placed.
        failed => {
            // The same policy as `synth place`: a declared outline is kept
            // and never grown, its hints may be relaxed, and a sidecar is the
            // author's floorplan, so it gets no fallback.
            if let Some(legal) = synth_place::fallback_placement(board, has_sidecar) {
                if let Some(warning) = legal.relaxation_warning() {
                    eprintln!("placement fallback: {warning}");
                }
                let warnings = legal
                    .hard_hint_diagnostic(board, &board.name)
                    .into_iter()
                    .collect();
                let mut placement = legal.placement;
                let hard_pinned =
                    hard_pinned_parts(board, sidecar).map_err(synth_place::PlaceError::Sidecar)?;
                synth_place::finish_outline_pinned(board, &mut placement, &hard_pinned);
                return Ok((placement, warnings));
            }
            return Err(failed
                .err()
                .unwrap_or_else(|| synth_place::PlaceError::NoLegalPosition {
                    refdes: board
                        .components
                        .first()
                        .map_or_else(|| "board".to_string(), |component| component.refdes.clone()),
                    board_w_mm: board.outline.as_ref().map_or(0.0, |o| o.width.to_mm()),
                    board_h_mm: board.outline.as_ref().map_or(0.0, |o| o.height.to_mm()),
                    tried: board.components.len(),
                    retry_refdes: None,
                }));
        }
    };
    let mut best = finish_best_candidate(candidates, finish_after, has_sidecar);
    // A sidecar is the author's own floorplan.
    if !has_sidecar {
        let unseated = best.components.clone();
        synth_place::seat_support_parts(board, &mut best, |before, after| {
            no_less_sound(board, before, after)
        });
        // Seating takes parts away from where the outline was fitted round
        // them: fit an auto-sized outline again round where they are now, so
        // an edge they left is not exported as an empty band. A refit that
        // would leave a plane pad no rim for its stitching via is not kept.
        if board.outline.is_none() && best.components != unseated {
            let mut refit = best.clone();
            synth_place::refit_outline(board, &mut refit);
            if pcb::plane_pad_rim_kept(board, &refit) {
                best = refit;
            }
        }
    }
    // Anneal the finished layout, with the
    // docked connectors on their edges, and keep it when it is no less sound.
    let final_seeds: u64 =
        if !has_sidecar && board.outline.is_none() && synth_place::anneal_enabled() {
            12
        } else {
            0
        };
    // The seeds run four at a time, each round from the best kept so far, so
    // a later round can only improve on it; one that is no smaller or less
    // sound is dropped. Within a round they are judged in seed order, so the
    // result is the same on any number of cores.
    let anneal_seed = |from: &synth_place::Placement, seed: u64| {
        let mut annealed = synth_place::anneal_compact(
            board,
            from,
            synth_place::anneal_gaps(),
            synth_place::placement_seed(0xF1A1 + seed * 0x9E37),
        )?;
        synth_place::fit_outline_with_passive_margin_mm(
            board,
            &mut annealed,
            synth_place::tight_edge_margin_mm(board),
            synth_place::passive_edge_margin_mm(board),
        );
        synth_place::trim_outline_to_grid(board, &mut annealed);
        let origin = annealed.board_outline.min;
        for placed in &mut annealed.components {
            placed.center = synth_geometry::Point::new(
                placed.center.x_nm - origin.x_nm,
                placed.center.y_nm - origin.y_nm,
            );
        }
        annealed.board_outline = synth_geometry::Rect::new(
            synth_geometry::Point::new(0, 0),
            synth_geometry::Point::new(
                annealed.board_outline.width_nm(),
                annealed.board_outline.height_nm(),
            ),
        );
        synth_place::floorplan::seat_connector_depth(board, &mut annealed);
        Some(annealed)
    };
    let seeds: Vec<u64> = (0..final_seeds).collect();
    for round in seeds.chunks(4) {
        use rayon::prelude::*;
        let from = best.clone();
        let annealed_round: Vec<Option<synth_place::Placement>> = round
            .par_iter()
            .map(|seed| anneal_seed(&from, *seed))
            .collect();
        for annealed in annealed_round.into_iter().flatten() {
            let area = |p: &synth_place::Placement| {
                synth_geometry::nm_to_mm(p.board_outline.width_nm())
                    * synth_geometry::nm_to_mm(p.board_outline.height_nm())
            };
            // Area and wire together, as the anneal and the ranking weigh them.
            let cost = |p: &synth_place::Placement| {
                area(p) + synth_place::WIRE_WEIGHT * synth_place::signal_wire_mm(board, p)
            };
            // A pad pair the fab's solder-mask web cannot separate bridges once
            // the mask is opened: no smaller board is worth one more of those.
            let mask_web = |placement: &synth_place::Placement| {
                synth_drc::check_soldermask_sliver(board, placement, &manufacturer_profile(board))
                    .len()
            };
            let sound = no_less_sound(board, &best, &annealed)
                && synth_place::support_reach(board, &annealed).too_far
                    <= synth_place::support_reach(board, &best).too_far
                && mask_web(&annealed) <= mask_web(&best);
            let rim = pcb::plane_pad_rim_kept(board, &annealed);
            // Correctness before size: a layout that breaks fewer rules and none
            // more is taken even when it is larger. A smaller one is taken only
            // when it breaks no rule more.
            let breaks = |placement: &synth_place::Placement| {
                let (violations, contracts, ..) = placement_key(board, placement);
                [
                    violations,
                    contracts,
                    mask_web(placement),
                    synth_place::support_reach(board, placement).too_far,
                    synth_place::tht_smd_too_close(board, placement).len(),
                ]
            };
            let (after, before) = (breaks(&annealed), breaks(&best));
            // And each DRC rule by its code, so fixing one finding never pays
            // for a new one of another kind.
            let (after_codes, before_codes) =
                (rule_breaks(board, &annealed), rule_breaks(board, &best));
            let no_code_more = after_codes
                .iter()
                .all(|(code, n)| *n <= before_codes.get(code).copied().unwrap_or(0));
            let fewer =
                no_code_more && after != before && after.iter().zip(before).all(|(a, b)| *a <= b);
            if rim && (fewer || (sound && no_code_more && cost(&annealed) < cost(&best))) {
                best = annealed;
            }
        }
    }
    // A hard sidecar entry legalisation had to move is a conflict in the
    // author's floorplan; say so rather than export it somewhere else.
    let warnings = sidecar
        .filter(|path| path.exists())
        .and_then(|path| synth_place::moved_hard_pin_diagnostic(board, &best, path, &board.name))
        .into_iter()
        .collect();
    Ok((best, warnings))
}

/// Choose among the sweep's candidates and finish the chosen one.
fn finish_best_candidate(
    candidates: Vec<(Board, synth_place::Placement)>,
    finish_after: bool,
    has_sidecar: bool,
) -> synth_place::Placement {
    // A candidate the finish will dock is
    // ranked on its docked outline, the edge it will be exported with. Ranked
    // on the undocked fit, a wired connector with no edge hint reads as short
    // of its edge (E-SYNTH-DRC-024) on every compact candidate, and only a
    // layout that happens to leave it outermost escapes that.
    let docked_key = |source: &Board, placement: &synth_place::Placement| {
        let key = placement_key(source, placement);
        if !finish_after {
            return key;
        }
        let docked: std::collections::HashSet<String> = synth_place::wired_free_connectors(source)
            .into_iter()
            .filter_map(|id| source.component(id).map(|c| c.refdes.clone()))
            .collect();
        let undocked_depth = synth_drc::check_with_stackup(
            source,
            placement,
            &synth_pcb::Routing::default(),
            &synth_drc::ManufacturerProfile::jlc_standard(),
            &synth_geometry::StackupProfile::for_board(source),
        )
        .violations
        .iter()
        .filter(|v| {
            v.code == "E-SYNTH-DRC-024"
                && !v.components.is_empty()
                && v.components.iter().all(|c| docked.contains(c))
        })
        .count();
        (
            key.0.saturating_sub(undocked_depth),
            key.1,
            key.2,
            key.3,
            key.4,
            key.5,
        )
    };
    let finish = |source: &Board, mut best: synth_place::Placement| {
        if finish_after {
            synth_place::finish_default_placement(source, &mut best, has_sidecar);
            let placed = best.clone();
            // finish_outline runs the same tight/passive rim fit and grid trim as
            // the export's other candidates, then the refine loop and compaction.
            synth_place::finish_outline(source, &mut best);
            // A plane pad needs 1 mm of rim for its stitching via. Compaction can
            // eat that on a small board, so keep the uncompacted fit rather than
            // export a plane no via can reach.
            if !pcb::plane_pad_rim_kept(source, &best) {
                best = uncompacted_plane_fit(source, &placed);
                // A plane pad that a rim this wide still blocks is left for
                // the router. Say so here, so that the export's warning is
                // not read as a compaction regression.
                if !pcb::plane_pads_stitchable(source, &best) {
                    eprintln!(
                        "note: a plane pad has no stitching-via room even on the uncompacted \
                         outline; the export will report the pad"
                    );
                }
            }
        }
        best
    };
    // Ranked as they will be finished, not as they stand: the finish docks
    // and seats connectors, and a seat can carry a pad into a rule its
    // neighbour keeps (a through-hole shell an SMD pad 2.1 mm off). Take the
    // first, in ranked order, that the finish breaks no rule more on; when
    // none, the best finished.
    let mut ranked: Vec<(Board, synth_place::Placement)> = candidates;
    ranked.sort_by_cached_key(|(source, placement)| docked_key(source, placement));
    #[allow(clippy::type_complexity)]
    let mut fallback: Option<(
        (usize, usize, usize, usize, u64, u64),
        Board,
        synth_place::Placement,
    )> = None;
    for (source, placement) in ranked {
        let predicted = docked_key(&source, &placement);
        let finished = finish(&source, placement);
        let key = placement_key(&source, &finished);
        if !finish_after || key.0 <= predicted.0 {
            return finished;
        }
        if fallback
            .as_ref()
            .is_none_or(|(best_key, ..)| key < *best_key)
        {
            fallback = Some((key, source, finished));
        }
    }
    fallback
        .map(|(_, _, placement)| placement)
        .expect("the hinted placement is always a candidate")
}

/// Skew a declared pair is held to when the design names no budget, in mm. At
/// about 7 ps per mm it is under 2 ps, a small part of a bit even at 10 Gb/s.
const DEFAULT_PAIR_SKEW_MM: f64 = 0.25;

/// How far, in mm, [`uncompacted_plane_fit`] widens the rim at each step.
const PLANE_RIM_STEP_MM: f64 = 0.5;
/// How many steps [`uncompacted_plane_fit`] takes at most: 2 mm in all, a
/// full plane via and its clearance past a pad.
const PLANE_RIM_STEPS: u32 = 4;

/// Fit the outline round `placed` with the export's usual rim, widened in
/// steps until every plane pad has a legal stitching via beside it. The
/// usual rim is sized for parts, not for a via past a part's outer pads, and
/// the only spot it leaves on a small board can be inside the pad itself.
/// A declared outline is never widened.
fn uncompacted_plane_fit(board: &Board, placed: &synth_place::Placement) -> synth_place::Placement {
    let tight = synth_place::tight_edge_margin_mm(board);
    let passive = synth_place::passive_edge_margin_mm(board);
    let steps = if board.outline.is_none() {
        PLANE_RIM_STEPS
    } else {
        0
    };
    let mut fitted = placed.clone();
    for step in 0..=steps {
        let extra = f64::from(step) * PLANE_RIM_STEP_MM;
        fitted = placed.clone();
        synth_place::fit_outline_with_passive_margin_mm(
            board,
            &mut fitted,
            tight + extra,
            passive + extra,
        );
        synth_place::trim_outline_to_grid(board, &mut fitted);
        if pcb::plane_pads_stitchable(board, &fitted) {
            break;
        }
    }
    fitted
}

/// Whether `after` is at least as good as `before` on everything the candidate
/// choice ranks above size, and a plane pad it could stitch still can be.
fn no_less_sound(
    board: &Board,
    before: &synth_place::Placement,
    after: &synth_place::Placement,
) -> bool {
    // Each rule on its own: a layout that trades one break for another is not
    // as sound, even when the totals match.
    let sound = |placement| {
        let (violations, contracts, crowding, overlong, ..) = placement_key(board, placement);
        [
            violations,
            contracts,
            crowding,
            overlong,
            synth_place::tht_smd_too_close(board, placement).len(),
        ]
    };
    sound(after)
        .iter()
        .zip(sound(before))
        .all(|(after, before)| *after <= before)
        && (pcb::plane_pads_stitchable(board, after) || !pcb::plane_pads_stitchable(board, before))
}

/// Every placement the export chooses among, in a deterministic order.
///
/// The hinted placement is always first and always present; a hint-free
/// candidate is added only when every declared hint is soft, because a hard
/// hint is a contract the solver may not be talked out of. The export picks
/// the best of these by [`placement_key`]; a caller that has a router can pick
/// by route quality instead (see [`placement_candidates`]).
fn place_candidates(
    board: &Board,
    sidecar: Option<&Path>,
    finish_rules: bool,
) -> Result<Vec<(Board, synth_place::Placement)>, synth_place::PlaceError> {
    // Seeds 1 to 8: widening to 1..16 reproduced env_logger's failing
    // arrangement. The two density steps are offsets from the caller's
    // default margin, so the override moves the whole sweep.
    let margins = [relative_margin(-0.25), relative_margin(-0.5)];
    place_candidates_with_margins(
        board,
        sidecar,
        &margins,
        &[1, 2, 3, 4, 5, 6, 7, 8],
        finish_rules,
        false,
    )
}

/// One step below the tightest caller margin, tried only on dense boards.
/// Courtyard gaps this size are still far above any copper clearance the fab
/// profile checks, and a dense board has enough parallel channels that the
/// seeded repack gains area without stranding a net. 0.9 mm kept all 12 corpus
/// boards clean; 0.85 and 0.8 mm changed no board (Oct 2026).
fn relative_margin(offset: f64) -> f64 {
    (synth_place::default_part_margin_mm() + offset).max(0.25)
}

/// Seeds the tightest-margin sweep tries, taken from the end of the caller's
/// list. At 0.9 mm the first four seeds never won a corpus board, while seed
/// 7 gave sensor_logger its 2172 mm2 arrangement (Oct 2026).
const TIGHTEST_SWEEP_SEEDS: usize = 4;

/// Whether the seeded tight-margin sweep applies to a board of this size.
///
/// The sweep only changes the arrangement when the board has enough
/// equal-degree peers; below the gate it trades routing room for area. The
/// gate is the placer's dense tier so the two cannot drift apart.
fn uses_seeded_tight_margins(component_count: usize) -> bool {
    component_count >= synth_place::DENSE_BOARD_COMPONENTS
}

/// Generate candidates, additionally placing once per entry in `extra_margins`
/// and once per non-zero entry in `extra_seeds`.
///
/// The base set the export chooses among already tries a spread of alternate
/// seeds, so the export gets genuinely different legal arrangements to compare
/// even without a router; the place→route→re-place loop adds a spread of density
/// margins on top. A seed changes the order among equal-degree components,
/// which changes the greedy first-fit packing without relaxing any constraint.
/// Duplicate arrangements are removed, first occurrence kept, so the result
/// stays deterministic.
fn place_candidates_with_margins(
    board: &Board,
    sidecar: Option<&Path>,
    extra_margins: &[f64],
    extra_seeds: &[u64],
    finish_rules: bool,
    include_analytic: bool,
) -> Result<Vec<(Board, synth_place::Placement)>, synth_place::PlaceError> {
    // Match synth-place::place() and the MCP gates. Starting the export
    // with a different courtyard margin can select a different legal
    // placement, making the exported PCB disagree with the placement the
    // agent just reviewed.
    let margin = synth_place::default_part_margin_mm();
    // Flash packages are oriented so their QSPI edge faces the MCU; this
    // override has to be applied here too or export reruns placement with
    // a different orientation than the placer just used.
    let rotation_overrides = flash_rotation_overrides(board);
    let place = |board: &Board, margin: f64, seed: u64| {
        if finish_rules {
            synth_place::place_with_tuning_and_sidecar_seeded(
                board,
                margin,
                &rotation_overrides,
                sidecar,
                seed,
            )
        } else {
            synth_place::place_with_tuning_and_sidecar_seeded_unruled(
                board,
                margin,
                &rotation_overrides,
                sidecar,
                seed,
            )
        }
    };
    // The hinted pass is a candidate, not a precondition. Taking it with `?`
    // refused the whole export the moment it failed, before the unhinted
    // pass, the other margins or the other seeds had been tried — so a board
    // the hinted pass could not pack was rejected even when one of the others
    // would have placed it, and a complete floorplan could not rescue it.
    // Keep the error instead, and report it only if nothing places at all.
    // Each candidate is a full solve that depends on no other, so they are
    // listed first and solved side by side; the results are taken in the
    // order listed, so the choice is the same on any number of cores.
    let unhinted = {
        let mut unhinted = board.clone();
        for component in &mut unhinted.components {
            component.placement_hint = None;
        }
        unhinted
    };
    // (the board without its hints?, margin, seed)
    let mut jobs: Vec<(bool, f64, u64)> = vec![(false, margin, 0)];

    // A declared outline fixes the frame and, in the sidecar-driven flow, the
    // floorplan too. Margin and seed sweeps only repack an auto-sized board,
    // so skip them: they cost one full solve each and cannot change the result.
    if board.outline.is_none() {
        // The hinted placement is not automatically the better one. A hint pins a
        // part where the author asked, which can be worse for routing than where
        // the solver would have put it; the export path has no router to ask, so
        // it decides on legality first and on the route-aware estimate second.
        // Only a candidate that is no less legal is allowed to win.
        if hints_are_all_soft(board) {
            jobs.push((true, margin, 0));
        }

        for &extra in extra_margins {
            jobs.push((false, extra, 0));
        }

        for &seed in extra_seeds {
            if seed == 0 {
                continue;
            }
            jobs.push((false, margin, seed));
        }

        // A seeded tight-margin arrangement only helps a board whose parts have
        // enough equal-degree peers for the seed to change the row structure. On a
        // handful of parts the seed rediscovers the same packing while the tighter
        // margin eats the channel between courtyards: the 3-part ldo_block routes
        // cleanly at the canonical margins and fails as soon as a seeded tight
        // candidate wins on area. Dense boards keep the seeded sweep.
        if uses_seeded_tight_margins(board.components.len()) {
            // The tight margins at alternate seeds never won a dense corpus
            // board: their best lost to the base seed and to the 0.9 mm sweep, so
            // only the base margins above and the tightest sweep below run.
            for &seed in extra_seeds.iter().rev().take(TIGHTEST_SWEEP_SEEDS) {
                if seed == 0 {
                    continue;
                }
                jobs.push((false, relative_margin(-0.6), seed));
            }
        }
    }

    let mut candidates = Vec::new();
    let mut first_error = None;
    let solved: Vec<_> = {
        use rayon::prelude::*;
        jobs.par_iter()
            .map(|&(without_hints, margin, seed)| {
                place(if without_hints { &unhinted } else { board }, margin, seed)
            })
            .collect()
    };
    for (index, (&(without_hints, ..), result)) in jobs.iter().zip(solved).enumerate() {
        match result {
            Ok(candidate) => {
                let source = if without_hints { &unhinted } else { board };
                candidates.push((source.clone(), candidate));
            }
            // Only the hinted pass's error is reported, and only when
            // nothing places at all.
            Err(error) if index == 0 => first_error = Some(error),
            Err(_) => {}
        }
    }

    // The analytical seeds are route-loop candidates, not part of the
    // route-free export choice. The local four-board A/B (#383) measured the
    // unspaced seed on sensor_logger/secure_tracker and the spaced seed on
    // feather_m4_express; a failure here must never remove the export's own
    // candidates.
    if include_analytic {
        for place in [
            synth_place::place_with_analytic_seed_and_sidecar,
            synth_place::place_with_analytic_seed_spaced_and_sidecar,
        ] {
            if let Ok(candidate) = place(board, sidecar) {
                candidates.push((board.clone(), candidate));
            }
        }
    }

    // The export is what the external router and the independent DRC gate
    // judge, so it fits the tight rim here. The default placer keeps the
    // wider perimeter the built-in router's coverage tests need. A passive
    // that sets an edge takes the tighter passive rim: its pads still clear
    // the fab edge rule, and only the channel a connector or IC fans out
    // through has to stay wide.
    // A declared `outline` is the board the author asked for: fitting a tight
    // rim round the parts would silently replace it.
    if board.outline.is_none() {
        for (source, candidate) in &mut candidates {
            synth_place::fit_outline_with_passive_margin_mm(
                source,
                candidate,
                synth_place::tight_edge_margin_mm(source),
                synth_place::passive_edge_margin_mm(source),
            );
            synth_place::trim_outline_to_grid(source, candidate);
        }
    }
    // The outline is final now: put each corner-hinted mounting hole into the
    // corner it asked for when that spot is free.
    for (source, candidate) in &mut candidates {
        synth_place::snap_features_to_corners(
            source,
            candidate,
            synth_place::passive_edge_margin_mm(source),
        );
    }

    let mut distinct: Vec<(Board, synth_place::Placement)> = Vec::with_capacity(candidates.len());
    for (source, candidate) in candidates {
        if !distinct.iter().any(|(_, known)| *known == candidate) {
            distinct.push((source, candidate));
        }
    }
    if distinct.is_empty() {
        // Every pass failed. Report the hinted one's error: that is the board
        // as written, so it is the diagnostic the author can act on. Only a
        // failed hinted pass can leave this empty, and that pass records its
        // error, so there is always one to return.
        return Err(first_error.expect("a failed hinted pass records its error"));
    }
    Ok(distinct)
}

/// Ordering key for candidate placements: legality, then the hard edge
/// contracts, then routability, then the shape the outline would fit.
///
/// Violations lead — an illegal placement is never preferred, however short
/// its copper — then a candidate that keeps every hard edge-hinted connector
/// on its declared edge, then net hazards, then the layout's shape. Shape
/// only decides between candidates with the same legality, the same connector
/// contracts and the same count of overlong nets, so a denser arrangement
/// cannot buy its compactness with a routing hazard.
///
/// On a dense board whose rim hard edge hints fix, the shape term is dead
/// space plus a quarter of the box (in quarter square millimetres). The same
/// box can then hide very different amounts of air between the pinned rows,
/// and only the dead cells separate them. On every other board the box is the
/// right term: on a sparse board a handful of raster cells flips arrangements
/// that the box already orders correctly.
fn placement_key(
    board: &Board,
    placement: &synth_place::Placement,
) -> (usize, usize, usize, usize, u64, u64) {
    let mut violations = placement_score(board, placement);
    // With the anneal on, pads whose mask
    // openings would bridge are a placement violation too; a tight layout
    // that clears its courtyards can still put two parts' pads that close.
    if synth_place::anneal_enabled() {
        violations +=
            synth_drc::check_soldermask_sliver(board, placement, &manufacturer_profile(board))
                .len();
        // And a through-hole pad inside the fab's DFM distance of another
        // part's SMD pad, measured pad to pad as the fab measures it.
        violations += synth_place::tht_smd_too_close(board, placement).len();
        // And a part inside a keepout that shuts it out: it has a pad in
        // there that no track may reach.
        violations += synth_place::keepout_overlap_count(board, placement);
        // And a pad its neighbours leave no channel out of for a track of
        // its own net's width: no router connects it.
        violations += synth_place::boxed_pads(board, placement).len();
    }
    let mut contracts = hard_edge_contract_violations(board, placement);
    // A part a hard `near:` hint binds to an
    // anchor and the layout leaves outside its halo breaks the author's
    // contract as an edge part off its edge does. The anneal moved a buck's
    // output capacitors 13 mm from their inductor and still ranked first.
    if synth_place::anneal_enabled() {
        contracts += synth_place::hard_near_breaches(board, placement);
    }
    let estimate = synth_place::routability(board, placement);
    let area_nm2 = u64::try_from(placement.board_outline.width_nm().max(0)).unwrap_or(0)
        * u64::try_from(placement.board_outline.height_nm().max(0)).unwrap_or(0);
    // The wire a layout asks for counts with
    // its area, at the rate the anneal trades them. Ranked on area alone, the
    // smallest candidate won with half as much wire again as its neighbours,
    // and the router paid for it in vias and a cut-up ground pour.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let wire_mm2 = if synth_place::anneal_enabled() {
        (synth_place::WIRE_WEIGHT * synth_place::signal_wire_mm(board, placement)).max(0.0) as u64
    } else {
        0
    };
    let size = if board.components.len() >= synth_place::DENSE_BOARD_COMPONENTS
        && has_hard_edge_hint(board)
    {
        synth_place::dead_cells(board, placement) * 4 + area_nm2 / 1_000_000_000_000 + wire_mm2
    } else {
        area_nm2 + wire_mm2 * 1_000_000_000_000
    };
    (
        violations,
        contracts,
        thermal_crowding(board, placement),
        estimate.overlong_nets,
        size,
        estimate.copper_length_nm,
    )
}

/// Whether the design pins at least one connector to an edge with a hard hint.
///
/// Such a hint fixes the rim the outline has to keep, so the box cannot shrink
/// freely and the remaining win is the air between the pinned parts. A board
/// without one has no fixed rim to pack around, and its box already orders
/// candidates correctly.
fn has_hard_edge_hint(board: &Board) -> bool {
    board.components.iter().any(|component| {
        matches!(component.kind.as_str(), "connector" | "jack")
            && component.placement_hint.as_ref().is_some_and(|hint| {
                hint.priority == synth_ir::PlacementPriority::Hard && hint.edge.is_some()
            })
    })
}

/// Hard edge hints are contracts, not preferences: a connector the design
/// pins to an edge must stay in that edge's band and, when its part declares
/// a mating face, open outward.
///
/// The solver enforces this while it places, but one of its escapes — the
/// whole-canvas fallback a blocked band takes — can still leave a connector
/// in the middle of the board. Candidates differ in whether that happened, so
/// the export has to count it; otherwise a taller arrangement that routed
/// marginally better used to win with the connector stranded 13 mm from its
/// declared edge.
fn hard_edge_contract_violations(board: &Board, placement: &synth_place::Placement) -> usize {
    let band_cap_nm = synth_geometry::mm_to_nm(15.0);
    board
        .components
        .iter()
        .filter(|component| matches!(component.kind.as_str(), "connector" | "jack"))
        .filter_map(|component| {
            let hint = component.placement_hint.as_ref()?;
            let edge = hint.edge.as_ref()?;
            if hint.priority != synth_ir::PlacementPriority::Hard {
                return None;
            }
            let placed = placement
                .components
                .iter()
                .find(|candidate| candidate.id == component.id)?;
            let outline = placement.board_outline;
            let (distance_nm, board_edge) = match edge {
                synth_ir::PlacementEdge::Left => (
                    placed.center.x_nm - outline.min.x_nm,
                    synth_place::floorplan::BoardEdge::Left,
                ),
                synth_ir::PlacementEdge::Right => (
                    outline.max.x_nm - placed.center.x_nm,
                    synth_place::floorplan::BoardEdge::Right,
                ),
                synth_ir::PlacementEdge::Top => (
                    placed.center.y_nm - outline.min.y_nm,
                    synth_place::floorplan::BoardEdge::Top,
                ),
                synth_ir::PlacementEdge::Bottom => (
                    outline.max.y_nm - placed.center.y_nm,
                    synth_place::floorplan::BoardEdge::Bottom,
                ),
            };
            // The same band the solver's edge hint reserves, capped by the
            // board so a small outline cannot make it unreachable.
            let band_nm = band_cap_nm
                .min(outline.width_nm() / 3)
                .min(outline.height_nm() / 3);
            let off_edge = distance_nm > band_nm;
            let mis_faced = component
                .part
                .as_ref()
                .and_then(|part| part.footprint_dimensions.as_ref())
                .and_then(|dimensions| dimensions.mating_face)
                .is_some_and(|face| {
                    placed.rotation
                        != synth_place::floorplan::rotation_for_mating_edge(face, board_edge)
                });
            (off_edge || mis_faced).then_some(())
        })
        .count()
}

/// Pairs of hot components placed within [`HOT_SPACING_MM`] of each other.
///
/// Two parts that each run warm and sit close share a thermal envelope; the
/// gap is the cheapest thing a placer can fix, and unlike the route-aware terms
/// it needs no router. Lower is better, and a design with no declared
/// dissipation scores zero.
fn thermal_crowding(board: &Board, placement: &synth_place::Placement) -> usize {
    /// A part dissipating at least this much is treated as hot.
    const HOT_DISSIPATION_MW: f64 = 500.0;
    /// Two hot parts closer than this on both axes are crowded.
    const HOT_SPACING_MM: f64 = 15.0;

    let hot: Vec<synth_geometry::Point> = board
        .components
        .iter()
        .filter(|component| {
            component
                .part
                .as_ref()
                .and_then(|part| part.operating_conditions.as_ref())
                .and_then(|operating| operating.max_power_mw)
                .is_some_and(|mw| mw >= HOT_DISSIPATION_MW)
        })
        .filter_map(|component| {
            placement
                .components
                .iter()
                .find(|placed| placed.id == component.id)
                .map(|placed| placed.center)
        })
        .collect();

    let spacing_nm = synth_geometry::mm_to_nm(HOT_SPACING_MM);
    let mut crowded = 0;
    for i in 0..hot.len() {
        for j in (i + 1)..hot.len() {
            if (hot[i].x_nm - hot[j].x_nm).abs() <= spacing_nm
                && (hot[i].y_nm - hot[j].y_nm).abs() <= spacing_nm
            {
                crowded += 1;
            }
        }
    }
    crowded
}

/// Orientation overrides for QSPI flash on an RP2350 board.
/// Flash packages are oriented so their QSPI edge faces the MCU; this
/// override has to be applied on the export path too, or export reruns
/// placement with a different orientation than the placer just used.
fn flash_rotation_overrides(
    board: &Board,
) -> std::collections::HashMap<synth_ir::ComponentId, synth_geometry::Rotation> {
    let has_rp2350 = board.components.iter().any(|component| {
        component
            .part
            .as_ref()
            .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("rp2350"))
    });
    board
        .components
        .iter()
        .filter(|component| {
            has_rp2350
                && component
                    .part
                    .as_ref()
                    .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("w25q"))
        })
        .map(|component| (component.id, synth_geometry::Rotation::Zero))
        .collect()
}

/// Whether the board carries hints and every one of them is soft.
///
/// A hard hint is a contract — an edge connector stays on its edge, a
/// decoupling cap stays by its pin — and routability may not talk the export
/// path out of it. Soft hints are preferences, and those may be relaxed for a
/// placement that routes better.
fn hints_are_all_soft(board: &Board) -> bool {
    let mut saw_hint = false;
    for component in &board.components {
        if let Some(hint) = &component.placement_hint {
            saw_hint = true;
            if hint.priority == synth_ir::PlacementPriority::Hard {
                return false;
            }
        }
    }
    saw_hint
}

/// Count of placement-only DRC violations.
///
/// Evaluated against an empty copper set, so only the rules that do not
/// depend on traces can fire — which is exactly the set the export path
/// can act on before a router has run.
/// How many findings the placement DRC makes of each rule, by code.
fn rule_breaks(
    board: &Board,
    placement: &synth_place::Placement,
) -> std::collections::BTreeMap<String, usize> {
    let profile = synth_drc::ManufacturerProfile::jlc_standard();
    let stackup = synth_geometry::StackupProfile::for_board(board);
    let mut codes = std::collections::BTreeMap::new();
    for violation in synth_drc::check_with_stackup(
        board,
        placement,
        &synth_pcb::Routing::default(),
        &profile,
        &stackup,
    )
    .violations
    {
        *codes.entry(violation.code.clone()).or_insert(0) += 1;
    }
    codes
}

fn placement_score(board: &Board, placement: &synth_place::Placement) -> usize {
    let profile = synth_drc::ManufacturerProfile::jlc_standard();
    let stackup = synth_geometry::StackupProfile::for_board(board);
    synth_drc::check_with_stackup(
        board,
        placement,
        &synth_pcb::Routing::default(),
        &profile,
        &stackup,
    )
    .violations
    .len()
}

/// The profile of the manufacturer the board declares, resolved as the router
/// resolves it, so the exported rules and the router work to the same numbers.
pub(crate) fn manufacturer_profile(board: &Board) -> synth_drc::ManufacturerProfile {
    synth_drc::ManufacturerProfile::for_board(board)
}

/// The project's custom DRC rules (`<board>.kicad_dru`), from the board's
/// manufacturer profile. KiCad checks copper against the board edge and
/// against holes with rules that default to 0.5 mm and 0.25 mm, and
/// `kicad-cli` does not read them from the project file. An NPTH hole is an
/// edge to KiCad, so it gets its own rule at the hole-to-copper figure; KiCad
/// applies the last matching rule, so it comes after the general one.
/// The net classes the export writes to the KiCad project, as KiCad's
/// `net_settings.classes` JSON: each class's track width, clearance, via and
/// diff-pair geometry. KiCad's DRC enforces exactly these, so a layout pack
/// states them from here rather than recomputing them.
#[must_use]
pub fn kicad_net_classes(board: &Board) -> serde_json::Value {
    build_net_settings(board, std::iter::empty())["classes"].clone()
}

/// Rules that let the courtyards of overlaid alternatives overlap: one rule a
/// pair, so every other pair of courtyards is still checked.
fn overlaid_alternative_rules(pairs: &[(String, String)]) -> String {
    use std::fmt::Write as _;
    let mut rules = String::new();
    for (a, b) in pairs {
        let (a, b) = (a.replace('\'', ""), b.replace('\'', ""));
        let _ = writeln!(
            rules,
            "(rule \"overlaid alternatives {a} and {b}\"\n  (condition \"(A.Reference == '{a}' && B.Reference == '{b}') || (A.Reference == '{b}' && B.Reference == '{a}')\")\n  (constraint courtyard_clearance (min 0mm))\n  (severity ignore))"
        );
    }
    rules
}

/// Mark the fan-out of each fine-pitch grid package on the placed board and
/// add to the rules file the rule that lets it be escaped at the
/// fabricator's minimum clearance. Done last because it needs the board:
/// which packages are grids, and how far apart their pads stand. Returns the
/// board to write.
fn add_fan_outs(
    rules_path: &Path,
    pcb_text: String,
    board: &Board,
    project: &uuid::Uuid,
) -> Result<String, ExportError> {
    // Poured copper stays out of a jumper's window in the solder mask.
    let pcb_text = crate::mask_windows::apply(&pcb_text, project).unwrap_or(pcb_text);
    let Some(fan) = crate::fan_out::apply(
        &pcb_text,
        &manufacturer_profile(board),
        project,
        &board.areas,
    ) else {
        return Ok(pcb_text);
    };
    let written = std::fs::read_to_string(rules_path).unwrap_or_default();
    write_file(rules_path, &(written + &fan.rules))?;
    Ok(fan.pcb)
}

/// How far under the fabricator's figure the rule for the ring of a part's
/// hole is written, to absorb KiCad's own rounding of a ring at the limit.
const RING_MEASURING_SLACK_NM: i64 = 500;

/// The custom design rules the export writes to the board's `.kicad_dru`.
#[must_use]
pub fn kicad_design_rules(board: &Board) -> String {
    design_rules(&manufacturer_profile(board), board)
}

fn design_rules(profile: &synth_drc::ManufacturerProfile, board: &Board) -> String {
    use std::fmt::Write as _;
    let edge = synth_geometry::nm_to_mm(profile.min_copper_to_edge_nm);
    let hole = synth_geometry::nm_to_mm(profile.min_drill_to_copper_nm);
    let mut rules = format!(
        "(version 1)\n\
         (rule \"manufacturer copper to board edge\"\n  (constraint edge_clearance (min {edge}mm)))\n\
         (rule \"manufacturer copper to NPTH hole\"\n  (constraint edge_clearance (min {hole}mm))\n  (condition \"A.Pad_Type == 'NPTH, mechanical'\"))\n\
         (rule \"manufacturer copper to hole\"\n  (constraint hole_clearance (min {hole}mm)))\n"
    );
    // A fabricator asks more copper round the hole of a part's lead than
    // round a via. Board Setup has one ring minimum, which is the via's, so
    // the part hole's is a rule of its own.
    if profile.pth_annular_ring_nm() > profile.min_annular_ring_nm {
        // KiCad measures the ring of a pad that is turned or off the grid
        // in floating point: a ring drawn at exactly 0.15 mm was found to be
        // 0.149988 mm and refused. Half a micrometre is far under what a
        // drill can hold and keeps a pad at the limit on the right side.
        let ring =
            synth_geometry::nm_to_mm(profile.pth_annular_ring_nm() - RING_MEASURING_SLACK_NM);
        let _ = writeln!(
            rules,
            "(rule \"manufacturer ring around a part's plated hole\"\n  (constraint annular_width (min {ring}mm))\n  (condition \"A.Pad_Type == 'Through-hole'\"))"
        );
    }
    // The limits of each `area`, after the board's own rules, which they
    // replace inside the area, and before the rules below, which are each
    // narrower than a place on the board and so still win there.
    rules.push_str(&area_rules(board));
    // The named pad areas are emitted with the PCB. Scoping the relaxation to
    // the area, rather than the component courtyard, prevents an unrelated
    // ordinary via below a footprint from inheriting the filled-via process.
    // KiCad applies the last matching rule, so these come last.
    // A filled and capped via is declared by the board's `requires via_in_pad` as
    // well as by the component's escape, as the in-memory DRC reads it.
    let via_in_pad_required = board
        .required_processes
        .contains(&synth_ir::ProcessRequirement::ViaInPad);
    if let Some((land_nm, min_land_nm)) = profile
        .via_in_pad_land_nm()
        .zip(profile.via_in_pad_min_land_nm())
        .filter(|_| via_in_pad_required)
    {
        let land = synth_geometry::nm_to_mm(land_nm);
        let min_land = synth_geometry::nm_to_mm(min_land_nm);
        // Where the process drills a via-in-pad finer than an ordinary via, the
        // rule states that hole too. It overrides the board's own minimum for
        // these vias alone, so the project keeps stating the ordinary floor.
        let fine_hole = if profile.via_in_pad_drill_nm() < profile.min_drill_diameter_nm {
            format!(
                "\n  (constraint hole_size (min {}mm))",
                synth_geometry::nm_to_mm(profile.via_in_pad_drill_nm())
            )
        } else {
            String::new()
        };
        let ring = synth_geometry::nm_to_mm(profile.via_in_pad_land_extra_nm / 2);
        for pad in crate::pcb::via_in_pad_rule_pads(board) {
            let _ = writeln!(
                rules,
                "(rule \"filled and capped via in pad {}\"\n  (constraint annular_width (min {ring}mm))\n  (constraint via_diameter (min {min_land}mm)){fine_hole}\n  (condition \"A.Type == 'Via' && A.Diameter <= {land}mm && A.enclosedByArea('{}')\"))",
                pad.area_name, pad.area_name
            );
        }
    }
    // Spacing a net's working voltage needs past the flat floors
    // (`E-SYNTH-DRC-025`), so KiCad's zone fill and DRC keep it too. Empty
    // for a board with no such net.
    rules.push_str(&synth_drc::voltage_clearance::kicad_rules(board, profile));
    // Length and skew budgets have no KiCad net-class field, so they become
    // custom rules. Without these a board handed to a person carries no trace
    // of the budget the source declared.
    let derived = crate::pcb::derived_netclasses(board);
    for class in &board.netclasses {
        let name = class.name.replace('\'', "");
        let condition = class_condition(board, &class.name, &derived);
        if let Some(max) = class.max_length {
            let _ = writeln!(
                rules,
                "(rule \"netclass {name} length\"\n  (constraint length (min 0mm) (max {}mm))\n  (condition \"{condition}\"))",
                max.to_mm()
            );
        }
        if let Some(max) = class.max_skew {
            let _ = writeln!(
                rules,
                "(rule \"netclass {name} skew\"\n  (constraint skew (max {}mm))\n  (condition \"{condition}\"))",
                max.to_mm()
            );
        }
    }
    for pair in &board.diff_pairs {
        // A class budget covers the pair, and KiCad lets the last rule win, so
        // the default must not follow one.
        let in_class = [&pair.positive, &pair.negative].into_iter().any(|name| {
            let class = board
                .nets
                .iter()
                .find(|n| n.name == *name)
                .and_then(|n| n.netclass.as_deref());
            board
                .netclasses
                .iter()
                .any(|c| c.max_skew.is_some() && Some(c.name.as_str()) == class)
        });
        let (max, severity) = match pair.max_skew {
            Some(max) => (max.to_mm(), ""),
            None if in_class => continue,
            None => (DEFAULT_PAIR_SKEW_MM, "\n  (severity warning)"),
        };
        let positive = pair.positive.replace('\'', "");
        let negative = pair.negative.replace('\'', "");
        let _ = writeln!(
            rules,
            "(rule \"diff pair {positive}/{negative} skew\"{severity}\n  (constraint skew (max {max}mm))\n  (condition \"A.NetName == '{positive}' || A.NetName == '{negative}'\"))",
        );
    }
    // A rail whose class says nothing of its current is routed at the width
    // the current its parts draw through it needs (`E-SYNTH-DRC-015`): the
    // router draws a net at a matching rule's `opt` width. The floor stays the
    // process minimum, so a track may still neck down into a fine-pitch pad.
    // Only a rail that needs more than KiCad's 0.2 mm default gets a rule.
    let floor = synth_geometry::nm_to_mm(profile.min_trace_width_nm);
    for (id, rail) in synth_ir::current::rail_currents(board) {
        let Some(net) = board.net(id) else {
            continue;
        };
        let class = net
            .netclass
            .as_deref()
            .and_then(|name| board.netclasses.iter().find(|class| class.name == name));
        if class.is_some_and(|class| {
            class.plane || class.current.is_some() || class.trace_width.is_some()
        }) {
            continue;
        }
        #[allow(clippy::cast_possible_truncation)] // mA → µA, far below i64::MAX
        let width = synth_geometry::nm_to_mm(synth_drc::current_width_nm(
            board,
            (rail.ma * 1000.0).round() as i64,
        ));
        if width <= 0.2 + 1e-9 {
            continue;
        }
        let name = net.name.replace('\'', "");
        let _ = writeln!(
            rules,
            "(rule \"net {name} current\"\n  (constraint track_width (min {floor}mm) (opt {width:.3}mm))\n  (condition \"A.NetName == '{name}'\"))"
        );
    }
    // A corridor keepout declares nets whose copper must pass through it
    // (`keepout NAME { … allow "NET", … }`). KiCad keepout restrictions are
    // net-blind — `(tracks not_allowed)` would forbid the corridor's own
    // lanes — so the exporter emits the corridor as a pure named rule area
    // (`build_named_rule_area` in `pcb.rs`) and carries the exclusion here,
    // one disallow rule for tracks and one for vias of every net the
    // keepout does not allow. The rule names contain the area name the
    // zone was written with, so the two files must stay in step.
    for keepout in &board.keepouts {
        if keepout.allowed_nets.is_empty() || keepout.radius.is_none() {
            continue;
        }
        let area = format!("{} keepout", keepout.name).replace('\'', "");
        let not_allowed = keepout
            .allowed_nets
            .iter()
            .map(|net| format!("A.NetName != '{}'", net.replace('\'', "")))
            .collect::<Vec<_>>()
            .join(" && ");
        let _ = writeln!(
            rules,
            "(rule \"keepout {area} other nets' tracks\"\n  (constraint disallow track)\n  (condition \"A.insideArea('{area}') && {not_allowed}\"))"
        );
        let _ = writeln!(
            rules,
            "(rule \"keepout {area} other nets' vias\"\n  (constraint disallow via)\n  (condition \"A.insideArea('{area}') && {not_allowed}\"))"
        );
    }
    rules.push_str(&layer_pin_rules(board, &derived));
    rules
}

/// The limits of each `area` as custom rules. Clearance is pairwise (either
/// object may intersect the area), track width is unary, and the KiCad
/// `hole_size`/`annular_width` constraints also apply to through-hole pads, so
/// those constraints must be limited to vias explicitly. An area that states
/// no limit gets no rule; its rule area is still on the board.
fn area_rules(board: &Board) -> String {
    fn sexp_string(value: &str) -> String {
        crate::sexp::Sexp::str(value)
            .to_string_pretty()
            .trim_end()
            .to_string()
    }

    fn expression_string(value: &str) -> String {
        // The expression lives inside an s-expression string, so Sexp handles
        // the outer quoting. Use the other quote style for names containing
        // apostrophes, and escape the chosen delimiter and backslashes.
        let quote = if value.contains('\'') { '"' } else { '\'' };
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push(quote);
        for ch in value.chars() {
            if ch == '\\' || ch == quote {
                quoted.push('\\');
            }
            quoted.push(ch);
        }
        quoted.push(quote);
        quoted
    }

    fn rule(name: &str, constraints: &[String], condition: &str) -> String {
        format!(
            "(rule {}\n{}\n  (condition {}))\n",
            sexp_string(name),
            constraints.join("\n"),
            sexp_string(condition),
        )
    }

    fn constraint(kind: &str, limit: Option<synth_ir::Length>) -> Option<String> {
        Some(format!("  (constraint {kind} (min {}mm))", limit?.to_mm()))
    }

    let mut rules = String::new();
    for area in &board.areas {
        let limits = &area.limits;
        let area_arg = expression_string(&area.name);
        let area_a = format!("A.intersectsArea({area_arg})");
        if let Some(clearance) = constraint("clearance", limits.min_clearance) {
            let condition = format!("{area_a} || B.intersectsArea({area_arg})");
            rules.push_str(&rule(
                &format!("{} clearance", area.name),
                &[clearance],
                &condition,
            ));
        }
        if let Some(trace_width) = constraint("track_width", limits.min_trace_width) {
            rules.push_str(&rule(
                &format!("{} track width", area.name),
                &[trace_width],
                &area_a,
            ));
        }
        let via_constraints: Vec<String> = [
            constraint("hole_size", limits.min_drill),
            constraint("via_diameter", limits.min_via_diameter),
            constraint("annular_width", limits.min_annular_ring),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !via_constraints.is_empty() {
            rules.push_str(&rule(
                &format!("{} via limits", area.name),
                &via_constraints,
                &format!("A.Type == 'Via' && {area_a}"),
            ));
        }
    }
    rules
}

/// The KiCad rule condition for a declared class's nets. A net with a
/// controlled impedance is assigned to its derived class in the project file
/// KiCad reads, so the condition also names that derived class.
fn class_condition(
    board: &Board,
    class_name: &str,
    derived: &[crate::pcb::DerivedNetClass],
) -> String {
    let mut names = vec![class_name.to_string()];
    for class in derived {
        let joined = class
            .nets
            .iter()
            .any(|net| board.net(*net).and_then(|net| net.netclass.as_deref()) == Some(class_name));
        if joined && !names.contains(&class.name) {
            names.push(class.name.clone());
        }
    }
    names
        .iter()
        .map(|name| format!("A.NetClass == '{}'", name.replace('\'', "")))
        .collect::<Vec<_>>()
        .join(" || ")
}

/// A `netclass { layers … }` pin as KiCad custom rules, so `kicad-cli pcb
/// drc` and a person editing the board both see it: a track of the class on
/// any other copper layer is a violation, and a class held to one layer may
/// not use a via, since a through via leaves that layer.
fn layer_pin_rules(board: &Board, derived: &[crate::pcb::DerivedNetClass]) -> String {
    use std::fmt::Write as _;
    let copper: Vec<String> = match board.layers {
        0 | 1 => Vec::new(),
        count => std::iter::once("F.Cu".to_string())
            .chain((1..count - 1).map(|inner| format!("In{inner}.Cu")))
            .chain(std::iter::once("B.Cu".to_string()))
            .collect(),
    };
    let mut rules = String::new();
    for class in board.netclasses.iter().filter(|c| !c.layers.is_empty()) {
        let name = &class.name;
        let condition = class_condition(board, name, derived);
        for layer in copper.iter().filter(|l| !class.layers.contains(l)) {
            let _ = write!(
                rules,
                "(rule \"netclass {name} stays off {layer}\"\n  (layer \"{layer}\")\n  \
                 (condition \"{condition}\")\n  (constraint disallow track))\n"
            );
        }
        if class.layers.len() == 1 {
            let _ = write!(
                rules,
                "(rule \"netclass {name} changes no layer\"\n  \
                 (condition \"{condition}\")\n  (constraint disallow via))\n"
            );
        }
    }
    rules
}

/// The `board.design_settings` block for a board's declared manufacturer.
///
/// Every minimum the profile carries is written out, because three parties
/// read these numbers and they have to be the same numbers:
///
/// - `kicad-cli pcb drc`, whose rule has nothing to check against when the
///   key is absent;
/// - the external router, which is asked to preserve "the board's declared
///   minimums" and can only preserve what the project states — KiCad writes
///   `0` for *not configured*, and a router reads that as *unset*;
/// - [`synth_router::validate`], which judges the returned copper against
///   this same profile.
///
/// Writing only clearance and track width is what made the manufacturing
/// stage unpassable: with no `min_through_hole_diameter` the router had no
/// drill floor to hold, took the 0.15 mm rung its fabrication tier allows,
/// and Synth then rejected the board against the profile's 0.3 mm. Native
/// DRC passed the same board, having been given no drill rule either.
fn design_settings(board: &Board) -> serde_json::Value {
    let profile = manufacturer_profile(board);
    let mm = synth_geometry::nm_to_mm;
    // KiCad enforces the annular ring as (diameter - drill) / 2, so the
    // smallest legal via diameter follows from the two minima the profile
    // does carry rather than being a fourth number to pick.
    let min_via_diameter = mm(profile.min_via_diameter_nm());
    let rules = json!({
        "min_clearance": mm(profile.min_copper_clearance_nm),
        "min_track_width": mm(profile.min_trace_width_nm),
        "min_through_hole_diameter": mm(profile.min_drill_diameter_nm),
        "min_via_annular_width": mm(profile.min_annular_ring_nm),
        "min_via_diameter": min_via_diameter,
        "min_copper_edge_clearance": mm(profile.min_copper_to_edge_nm),
        "min_hole_clearance": mm(profile.min_drill_to_copper_nm),
    });
    // `defaults` seeds Board Setup for a human opening the project;
    // `rules` is the set DRC and the router read. KiCad 10 may discard
    // legacy setup minima when it first saves a generated board, and an
    // empty `board` object then silently restores its own 0.2 mm
    // clearance, so both are stated.
    let mut settings = json!({
        "defaults": rules.clone(),
        "rules": rules,
    });
    if profile.name == "jlc-hdi" {
        settings["meta"] = json!({"version": 2});
        settings["rules"]["min_microvia_diameter"] = json!(mm(profile.microvia_diameter_nm));
        settings["rules"]["min_microvia_drill"] = json!(mm(profile.microvia_drill_nm));
    }
    json!({"design_settings": settings})
}

/// Build the `.kicad_pro` `net_settings` block (schematic-quality
/// plan Phase B1).
///
/// Emits one class entry per class the board actually uses (fixed
/// semantic classes first, then author-declared ones, `Default`
/// always present), each with `schematic_color` / `pcb_color` from the
/// deterministic palette, plus `netclass_assignments` mapping every
/// non-Default net to its class. KiCad then colours wires and labels
/// automatically and preserves the encoding across edits.
fn build_net_settings<'a>(
    board: &Board,
    layouts: impl Iterator<Item = &'a synth_layout::Layout>,
) -> serde_json::Value {
    use std::collections::BTreeMap;

    let mut assignments = synth_layout::netclass::classify_nets(board);
    let derived = crate::pcb::derived_netclasses(board);
    for class in &derived {
        let color = synth_layout::netclass::net_class_color(&class.name);
        for net in &class.nets {
            if let Some(assignment) = assignments.iter_mut().find(|a| a.net == *net) {
                assignment.class.clone_from(&class.name);
                assignment.color = color;
            }
        }
    }
    let mut names = synth_layout::netclass::class_names(board, &assignments);
    if !names.iter().any(|n| n == "Default") {
        names.push("Default".to_string());
    }
    // Class → hue: assignment colours first (fixed palette / declared
    // override), then declared classes with no member net.
    let mut colors: BTreeMap<String, [u8; 3]> = BTreeMap::new();
    for a in &assignments {
        colors.insert(a.class.clone(), a.color);
    }
    for nc in &board.netclasses {
        colors.entry(nc.name.clone()).or_insert_with(|| {
            nc.color
                .unwrap_or_else(|| synth_layout::netclass::net_class_color(&nc.name))
        });
    }
    // A class the author gave no clearance falls back to the manufacturer
    // minimum the router works to. KiCad checks the larger clearance of the
    // two classes involved, so KiCad's own 0.2 mm default would flag copper
    // the router placed legally.
    // A default never goes under the limits the board is held to, the
    // design's own minimum among them.
    let profile = manufacturer_profile(board);
    let floor_width = board
        .minimum
        .trace_width
        .map_or(0.0, synth_ir::Length::to_mm);
    let default_clearance = synth_geometry::nm_to_mm(profile.routing_clearance_nm());
    // Declared width/clearance per class, where the author set them.
    let mut rules: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    for nc in &board.netclasses {
        rules.insert(
            nc.name.clone(),
            (
                // A class with an impedance target or a current gets its
                // derived width (the wider of the two); any other class
                // without a width keeps KiCad's 0.2 mm default here. This is
                // the width the router draws the class's nets at: a class
                // that declared only a current was written at 0.2 mm, so
                // its nets were routed too thin for it and failed
                // E-SYNTH-DRC-015 after routing.
                if nc.trace_width.is_some() || nc.impedance.is_some() || nc.current.is_some() {
                    crate::pcb::class_width_mm(board, nc).unwrap_or(0.2)
                } else {
                    0.2
                },
                nc.clearance
                    .map_or(default_clearance, synth_ir::Length::to_mm),
            ),
        );
    }
    for class in &derived {
        rules.insert(
            class.name.clone(),
            (class.trace_width_mm, class.clearance_mm),
        );
    }

    // Declared via geometry per class. This is the copy that matters: KiCad 7
    // and later read net-class rules from the project file, and the router
    // reads them from the design rules it loads, so the `net_class` block in
    // the board is the legacy spelling nothing consumes. Both are written.
    let mut vias: BTreeMap<String, (f64, f64)> = board
        .netclasses
        .iter()
        .map(|nc| {
            (
                nc.name.clone(),
                crate::pcb::class_via_mm(&profile, Some(nc)),
            )
        })
        .collect();
    for class in &derived {
        vias.insert(
            class.name.clone(),
            (class.via_diameter_mm, class.via_drill_mm),
        );
    }

    let mut pairs: BTreeMap<String, (f64, f64)> = board
        .netclasses
        .iter()
        .filter_map(|nc| {
            Some((
                nc.name.clone(),
                crate::pcb::declared_pair_geometry(board, nc)?,
            ))
        })
        .collect();
    for class in &derived {
        if let Some(pair) = class.diff_pair {
            pairs.insert(class.name.clone(), pair);
        }
    }

    let rgba = |rgb: [u8; 3]| format!("rgba({}, {}, {}, 1.000)", rgb[0], rgb[1], rgb[2]);
    let mut classes = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let rgb = colors
            .get(name)
            .copied()
            .unwrap_or_else(|| synth_layout::netclass::net_class_color(name));
        let (track_width, clearance) = rules
            .get(name.as_str())
            .copied()
            .unwrap_or((0.2, default_clearance));
        // An undeclared class takes the same default the board's `net_class`
        // block takes. The previous 0.6 over a 0.4 drill left a 0.10 mm
        // annular ring, under JLC's 0.13 mm floor, so every net class Synth
        // wrote asked for a via the declared process would not plate.
        let (via_diameter, via_drill) = vias
            .get(name.as_str())
            .copied()
            .unwrap_or_else(|| crate::pcb::class_via_mm(&profile, None));
        let track_width = track_width.max(floor_width);
        let (pair_width, pair_gap) = pairs.get(name.as_str()).copied().unwrap_or((0.2, 0.25));
        // KiCad gives Default the max priority so it always loses to a
        // specific class; specific classes count up from 0.
        let priority = if name == "Default" {
            i64::from(i32::MAX)
        } else {
            i64::try_from(index).unwrap_or(i64::from(i32::MAX) - 1)
        };
        classes.push(json!({
            "bus_width": 12,
            "clearance": clearance,
            "diff_pair_gap": pair_gap,
            "diff_pair_via_gap": 0.25,
            "diff_pair_width": pair_width,
            "line_style": 0,
            "microvia_diameter": 0.3,
            "microvia_drill": 0.1,
            "name": name,
            "pcb_color": rgba(rgb),
            "priority": priority,
            "schematic_color": rgba(rgb),
            "track_width": track_width,
            "via_diameter": via_diameter,
            "via_drill": via_drill,
            "wire_width": 6,
        }));
    }
    // Assignments are keyed on the name *KiCad* will know the net by,
    // not our IR name: KiCad derives net names from the drawing at
    // load time, so an assignment written against `net_7` matches
    // nothing. `kicad_net_names` maps a net to its power-symbol value
    // (`+3V3`) or its label spellings (`/SDA`, `SDA`); a glob pattern
    // covers the same label on a deeper sheet path. Nets with neither
    // are auto-named by KiCad and unreachable this way — the explicit
    // per-wire stroke in `schematic.rs` is what colours those.
    let mut visible: BTreeMap<synth_ir::NetId, Vec<String>> = BTreeMap::new();
    for layout in layouts {
        for (net, names) in synth_layout::netclass::kicad_net_names(layout) {
            let entry = visible.entry(net).or_default();
            entry.extend(names);
        }
    }
    for names in visible.values_mut() {
        names.sort();
        names.dedup();
    }
    let mut assignments_json = serde_json::Map::new();
    let mut patterns = Vec::new();
    for a in &assignments {
        if a.class == "Default" {
            continue;
        }
        // The board file names a net by its IR name, and the router reads the
        // classes by the names in the board it routes. A net drawn as a plain
        // wire has no label or power symbol, so it has no `visible` name and,
        // without this, no class: it routed at the 0.2 mm default whatever the
        // source declared.
        if let Some(net) = board.net(a.net).filter(|net| !net.auto_named) {
            assignments_json.insert(net.name.clone(), json!(a.class));
        }
        let Some(names) = visible.get(&a.net) else {
            continue;
        };
        for name in names {
            assignments_json.insert(name.clone(), json!(a.class));
            if let Some(bare) = name.strip_prefix('/') {
                patterns.push(json!({ "netclass": a.class, "pattern": format!("/*/{bare}") }));
            }
        }
    }
    let netclass_assignments = if assignments_json.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::Object(assignments_json)
    };
    json!({
        "classes": classes,
        "meta": { "version": 4 },
        "net_colors": serde_json::Value::Null,
        "netclass_assignments": netclass_assignments,
        "netclass_patterns": patterns,
    })
}

/// The layout the symbol library is built from: the first sheet's, with the power
/// flags of every other sheet added. A board split over several sheets puts a rail
/// label on one sheet only, and a library built from the first sheet alone would not
/// define that label's symbol, so ERC would report its instances as missing.
fn library_layout(sheets: &[synth_layout::sheets::SheetLayout]) -> synth_layout::Layout {
    let mut merged = sheets[0].layout.clone();
    for sheet in &sheets[1..] {
        for flag in &sheet.layout.power_flags {
            if !merged.power_flags.iter().any(|f| f.label == flag.label) {
                merged.power_flags.push(flag.clone());
            }
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One rule a pair, naming both orders: KiCad may hand the two footprints
    /// to the rule either way round.
    #[test]
    fn overlaid_alternatives_get_one_courtyard_rule_a_pair() {
        let rules = overlaid_alternative_rules(&[("U1".to_string(), "U1_2".to_string())]);
        assert_eq!(rules.matches("(rule ").count(), 1, "{rules}");
        assert!(
            rules.contains("A.Reference == 'U1' && B.Reference == 'U1_2'"),
            "{rules}"
        );
        assert!(
            rules.contains("A.Reference == 'U1_2' && B.Reference == 'U1'"),
            "{rules}"
        );
        assert!(rules.contains("(constraint courtyard_clearance"), "{rules}");
        assert!(rules.contains("(severity ignore)"), "{rules}");
        assert!(overlaid_alternative_rules(&[]).is_empty());
    }

    #[test]
    fn sanitize_filename_strips_specials() {
        assert_eq!(sanitize_filename("hello world"), "hello_world");
        assert_eq!(sanitize_filename("ok-name_42"), "ok-name_42");
        assert_eq!(sanitize_filename("../etc/passwd"), "___etc_passwd");
        assert_eq!(sanitize_filename(""), "untitled");
    }

    #[test]
    fn seeded_tight_margins_start_exactly_at_the_dense_part_count() {
        let gate = synth_place::DENSE_BOARD_COMPONENTS;
        assert!(
            !uses_seeded_tight_margins(gate - 1),
            "a board with {} parts is below the dense gate",
            gate - 1
        );
        assert!(
            uses_seeded_tight_margins(gate),
            "a board with {gate} parts is the first that may run the sweep"
        );
    }

    #[test]
    fn a_declared_keepout_reaches_the_exported_pcb() {
        // The keepout is centred on the component its name matches (here
        // the refdes); with no component to anchor on it is not exported
        // at all (see `E-SYNTH-KEEPOUT-003`).
        let board = board_from(
            r#"board "b" {
                layers 2
                component A1: connector "header_1x3"
                keepout A1 { radius 5mm }
            }"#,
        );
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                synth_geometry::Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: board
                .components
                .iter()
                .map(|component| synth_place::ComponentPlacement {
                    id: component.id,
                    center: synth_geometry::Point::new(
                        synth_geometry::mm_to_nm(10.0),
                        synth_geometry::mm_to_nm(10.0),
                    ),
                    rotation: synth_geometry::Rotation::Zero,
                    layer: synth_geometry::Layer::Top,
                })
                .collect(),
        };
        let text = pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout")
        .to_string_pretty();
        assert!(text.contains("(name \"A1 keepout\")"), "{text}");
        assert!(text.contains("(keepout"), "{text}");
        assert!(text.contains("(tracks not_allowed)"), "{text}");
        // The zone is where the anchored component is placed, not at the
        // board centre. The 24-gon's first vertex is centre + reach on +x.
        let vertex = "(xy 15 10)";
        assert!(
            text.contains(vertex),
            "the keepout must sit on the anchor at 10,10, not the board centre: {text}"
        );
    }

    #[test]
    fn an_unanchored_keepout_is_not_exported_at_the_board_centre() {
        let board = board_from(r#"board "b" { layers 2 keepout antenna { radius 5mm } }"#);
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                synth_geometry::Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: vec![],
        };
        let text = pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout")
        .to_string_pretty();
        assert!(
            !text.contains("(keepout"),
            "a keepout with nothing to centre on has no geometry: {text}"
        );
        assert!(!text.contains("antenna keepout"), "{text}");
    }

    #[test]
    fn an_explicit_anchor_places_the_keepout_on_that_component() {
        // The keepout's own name matches nothing; `anchor "U1"` decides
        // where it lands.
        let board = board_from(
            r#"board "b" {
                layers 2
                component U1: connector "header_1x3"
                keepout antenna { radius 5mm anchor "U1" }
            }"#,
        );
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                synth_geometry::Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: board
                .components
                .iter()
                .map(|component| synth_place::ComponentPlacement {
                    id: component.id,
                    center: synth_geometry::Point::new(
                        synth_geometry::mm_to_nm(12.0),
                        synth_geometry::mm_to_nm(14.0),
                    ),
                    rotation: synth_geometry::Rotation::Zero,
                    layer: synth_geometry::Layer::Top,
                })
                .collect(),
        };
        let text = pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout")
        .to_string_pretty();
        let vertex = "(xy 17 14)";
        assert!(
            text.contains(vertex),
            "the keepout must sit on U1 at 12,14: {text}"
        );
    }

    #[test]
    fn an_unanchored_keepout_named_for_a_refdes_prefix_rings_that_component() {
        // The placer and validator resolve `keepout u` to `U1` by refdes
        // prefix; the exporter must write the zone in the same place.
        let board = board_from(
            r#"board "b" {
                layers 2
                component U1: connector "header_1x3"
                keepout u { radius 5mm }
            }"#,
        );
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                synth_geometry::Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: board
                .components
                .iter()
                .map(|component| synth_place::ComponentPlacement {
                    id: component.id,
                    center: synth_geometry::Point::new(
                        synth_geometry::mm_to_nm(12.0),
                        synth_geometry::mm_to_nm(14.0),
                    ),
                    rotation: synth_geometry::Rotation::Zero,
                    layer: synth_geometry::Layer::Top,
                })
                .collect(),
        };
        let text = pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout")
        .to_string_pretty();
        assert!(
            text.contains("(xy 17 14)"),
            "the keepout must sit on U1 at 12,14: {text}"
        );
    }

    /// An `area` is written as a rule area of its own name that forbids
    /// nothing, on its layers, and its limits as scoped rules that name it, in
    /// the form KiCad's own example of such a rule has. The board-wide rules
    /// of the project stay the board's.
    #[test]
    fn an_area_exports_scope_correct_rules_and_preserves_names() {
        let board = board_from(
            r#"board "b" {
                layers 4
                limits { min_clearance 0.125mm min_drill 0.3mm min_via_diameter 0.5mm min_annular_ring 0.1mm }
                area "underFPGA" {
                    polygon (138.72782mm, 206.274395mm) (163.52782mm, 206.274395mm) (163.52782mm, 230.474395mm) (138.72782mm, 230.474395mm)
                    limits { min_clearance 0.1mm  min_drill 0.2mm  min_via_diameter 0.4mm }
                }
                area "inner only" {
                    polygon (2mm, 28mm) (8mm, 28mm) (5mm, 33mm)
                    layers "In1.Cu", "In2.Cu"
                    limits { min_trace_width 0.09mm min_annular_ring 0.075mm }
                }
                area "underFPGA's north" {
                    polygon (9mm, 28mm) (14mm, 28mm) (12mm, 33mm)
                    limits { min_trace_width 0.08mm }
                }
                area "named only" { polygon (0mm, 0mm) (1mm, 0mm) (1mm, 1mm) }
            }"#,
        );
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                synth_geometry::Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: Vec::new(),
        };
        let text = pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("the board builds")
        .to_string_pretty();
        let read = synth_drc::pcb_read::PcbBoard::parse(&text).expect("the board reads");
        let zone = |name: &str| {
            read.zones
                .iter()
                .find(|zone| zone.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("no rule area `{name}`: {text}"))
        };
        let fpga = zone("underFPGA");
        assert!(fpga.rule_area);
        assert!(
            fpga.keepout.values().all(|value| value == "allowed"),
            "{:?}",
            fpga.keepout
        );
        assert_eq!(fpga.layers, ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
        let corners: Vec<(i64, i64)> = fpga.outlines[0]
            .1
            .iter()
            .map(|point| (point.x_nm, point.y_nm))
            .collect();
        assert_eq!(corners[0], (138_727_820, 206_274_395));
        assert_eq!(corners[2], (163_527_820, 230_474_395));
        assert_eq!(zone("inner only").layers, ["In1.Cu", "In2.Cu"]);
        assert_eq!(zone("inner only").outlines[0].1.len(), 3);
        assert!(zone("named only").rule_area);

        let rules = design_rules(&manufacturer_profile(&board), &board);
        assert!(
            rules.contains(
                "(rule \"underFPGA clearance\"\n  (constraint clearance (min 0.1mm))\n  (condition \"A.intersectsArea('underFPGA') || B.intersectsArea('underFPGA')\"))\n"
            ),
            "{rules}"
        );
        assert!(
            rules.contains(
                "(rule \"underFPGA via limits\"\n  (constraint hole_size (min 0.2mm))\n  (constraint via_diameter (min 0.4mm))\n  (condition \"A.Type == 'Via' && A.intersectsArea('underFPGA')\"))\n"
            ),
            "{rules}"
        );
        assert!(rules.contains(
            "(rule \"inner only track width\"\n  (constraint track_width (min 0.09mm))\n  (condition \"A.intersectsArea('inner only')\"))\n"
        ), "{rules}");
        assert!(rules.contains(
            "(rule \"inner only via limits\"\n  (constraint annular_width (min 0.075mm))\n  (condition \"A.Type == 'Via' && A.intersectsArea('inner only')\"))\n"
        ), "{rules}");
        assert!(rules.contains(
            "(rule \"underFPGA's north track width\"\n  (constraint track_width (min 0.08mm))\n  (condition \"A.intersectsArea(\\\"underFPGA's north\\\")\"))\n"
        ), "{rules}");
        // No limits, no rule; one rule an area.
        assert!(!rules.contains("named only"), "{rules}");
        assert_eq!(rules.matches("intersectsArea('underFPGA')").count(), 3);
        // The board-wide rules of the project are the board's own.
        let project = design_settings(&board)["design_settings"]["rules"].clone();
        assert_eq!(project["min_through_hole_diameter"], 0.3, "{project}");
        assert_eq!(project["min_clearance"], 0.125, "{project}");
        assert_eq!(project["min_via_diameter"], 0.5, "{project}");
    }

    #[test]
    fn a_corridor_keepout_exports_a_named_rule_area_not_a_blanket_keepout() {
        // `(tracks not_allowed)` would forbid the corridor's own lanes, so
        // a keepout that declares `allow` nets is emitted with every
        // keepout restriction left allowed and the exclusion carried by
        // the export's custom rules instead.
        let board = board_from(
            r#"board "b" {
                layers 2
                component U1: connector "header_1x3"
                keepout tmds_corridor {
                    radius 6mm
                    anchor "U1"
                    allow "TMDS_D2+", "TMDS_D2-"
                }
            }"#,
        );
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::from_center_half_extents(
                synth_geometry::Point::new(0, 0),
                synth_geometry::mm_to_nm(25.0),
                synth_geometry::mm_to_nm(25.0),
            ),
            components: board
                .components
                .iter()
                .map(|component| synth_place::ComponentPlacement {
                    id: component.id,
                    center: synth_geometry::Point::new(
                        synth_geometry::mm_to_nm(10.0),
                        synth_geometry::mm_to_nm(10.0),
                    ),
                    rotation: synth_geometry::Rotation::Zero,
                    layer: synth_geometry::Layer::Top,
                })
                .collect(),
        };
        let text = pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("plane fanout")
        .to_string_pretty();
        assert!(text.contains("(name \"tmds_corridor keepout\")"), "{text}");
        // The rule area excludes nothing by itself.
        assert!(
            text.contains("(tracks allowed)"),
            "the corridor must not forbid its own lanes: {text}"
        );
        // The custom rules carry the exclusion for the nets not allowed.
        let rules = design_rules(&manufacturer_profile(&board), &board);
        assert!(
            rules.contains("A.insideArea('tmds_corridor keepout')"),
            "the corridor rules key on the area name: {rules}"
        );
        assert!(rules.contains("A.NetName != 'TMDS_D2+'"), "{rules}");
        assert!(
            rules.contains("disallow track") && rules.contains("disallow via"),
            "{rules}"
        );
    }

    /// A corridor lets its own nets' lanes through and nothing else, and a
    /// plane is something else: a custom rule can flag a zone but cannot stop
    /// it filling, so the rule area itself refuses pour. An antenna feed's
    /// no-ground corridor otherwise kept its ground flood and DRC passed.
    /// A corridor that allows the poured net keeps the pour.
    #[test]
    fn a_corridor_keepout_refuses_pour_unless_it_allows_the_poured_net() {
        fn corridor_zone(allow: &str) -> String {
            let board = board_from(&format!(
                r#"board "b" {{
                    layers 4
                    component U1: connector "header_1x3"
                    component U2: connector "header_1x3"
                    component U3: connector "header_1x3"
                    connect U1.p1 -> U2.p1 as "GND"
                    connect U1.p1 -> U3.p1
                    connect U1.p2 -> U2.p2 as "RF_FEED"
                    power "GND" 0v {{
                        U1.p1
                    }}
                    keepout feed_corridor {{
                        radius 4mm
                        anchor "U1"
                        allow "{allow}"
                    }}
                }}"#
            ));
            let placement = synth_place::Placement {
                board_outline: synth_geometry::Rect::from_center_half_extents(
                    synth_geometry::Point::new(0, 0),
                    synth_geometry::mm_to_nm(25.0),
                    synth_geometry::mm_to_nm(25.0),
                ),
                components: board
                    .components
                    .iter()
                    .enumerate()
                    .map(|(index, component)| synth_place::ComponentPlacement {
                        id: component.id,
                        center: synth_geometry::Point::new(
                            synth_geometry::mm_to_nm(
                                10.0 * f64::from(u32::try_from(index).expect("three parts")),
                            ),
                            0,
                        ),
                        rotation: synth_geometry::Rotation::Zero,
                        layer: synth_geometry::Layer::Top,
                    })
                    .collect(),
            };
            let text = pcb::build_pcb(
                &board,
                &placement,
                &synth_pcb::Routing::default(),
                &uuid::Uuid::nil(),
                &std::collections::HashMap::new(),
                &[],
                &[],
            )
            .expect("plane fanout")
            .to_string_pretty();
            assert!(
                text.contains("(net_name \"GND\")"),
                "the board must pour ground: {text}"
            );
            let name = text
                .find("(name \"feed_corridor keepout\")")
                .expect("corridor rule area");
            let zone = text[..name].rfind("(zone").expect("zone head");
            let end = zone + text[zone..].find("(polygon").expect("zone polygon");
            text[zone..end].to_string()
        }

        let feed = corridor_zone("RF_FEED");
        assert!(feed.contains("(tracks allowed)"), "{feed}");
        assert!(feed.contains("(vias allowed)"), "{feed}");
        assert!(
            feed.contains("(copperpour not_allowed)"),
            "a signal corridor must keep the ground pour out: {feed}"
        );
        let ground = corridor_zone("GND");
        assert!(
            ground.contains("(copperpour allowed)"),
            "a corridor that lets ground through keeps its pour: {ground}"
        );
    }

    /// Seating support parts beside their pins runs after the outline is
    /// fitted. On this board it takes a capacitor and a pull-up from the top
    /// edge to the chips they serve, which left a 5 mm empty band along the
    /// top while the chip at the bottom sat on its edge. The exported outline
    /// now has no slack: fitting it again round the same parts does not
    /// shrink it.
    #[test]
    fn the_outline_follows_the_parts_seating_moves() {
        let board = board_from(include_str!("../tests/fixtures/seated_outline.synth"));
        let placed = place_for_export_default(&board, None).expect("places");
        let mut refit = placed.clone();
        synth_place::refit_outline(&board, &mut refit);
        let area = |placement: &synth_place::Placement| {
            synth_geometry::nm_to_mm(placement.board_outline.width_nm())
                * synth_geometry::nm_to_mm(placement.board_outline.height_nm())
        };
        assert!(
            area(&refit) >= area(&placed) * 0.999,
            "the exported outline {:?} has slack: refit is {:?}",
            placed.board_outline,
            refit.board_outline
        );
    }

    fn board_from(src: &str) -> Board {
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let parsed = synth_parser::parse(src, "inline.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        synth_ir::lower(&parsed.ast.unwrap(), &registry, "inline.synth")
            .board
            .unwrap()
    }

    /// An MCU, a header, and (`dense`) eighteen 0603s to pass the dense-part
    /// gate. `hint` pins the header to the right edge as a hard contract.
    fn edge_candidate_board(hint: bool, dense: bool) -> Board {
        use std::fmt::Write as _;
        let mut src = String::from("board \"edge_candidate\" {\n  layers 2\n");
        src.push_str("  component U1: mcu \"rp2350\"\n");
        src.push_str("  component J1: connector \"header_1x3\"");
        if hint {
            src.push_str(" { placement_hint { edge: right priority: hard } }");
        }
        src.push('\n');
        if dense {
            for index in 1..=18 {
                writeln!(src, "  component C{index}: capacitor \"c_generic_0603\"").unwrap();
            }
        }
        src.push_str("}\n");
        board_from(&src)
    }

    /// Manual 60 x 30 mm arrangement of [`edge_candidate_board`]: the MCU on
    /// the right, the header at `connector_x_mm`, the passives in two rows.
    fn edge_candidate_placement(board: &Board, connector_x_mm: f64) -> synth_place::Placement {
        use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
        let mut passive = 0_u32;
        let components = board
            .components
            .iter()
            .map(|component| {
                let (x_mm, y_mm) = match component.refdes.as_str() {
                    "U1" => (45.0, 15.0),
                    "J1" => (connector_x_mm, 15.0),
                    _ => {
                        let column = f64::from(passive % 9);
                        let row = if passive < 9 { 3.0 } else { 27.0 };
                        passive += 1;
                        (5.0 + column * 6.0, row)
                    }
                };
                synth_place::ComponentPlacement {
                    id: component.id,
                    center: Point::new(mm_to_nm(x_mm), mm_to_nm(y_mm)),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                }
            })
            .collect();
        synth_place::Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0))),
            components,
        }
    }

    fn sidecar_entry(
        x: f64,
        y: f64,
        layer: Option<&str>,
    ) -> synth_layout::sidecar::SidecarPlacement {
        synth_layout::sidecar::SidecarPlacement {
            x,
            y,
            rotation: synth_layout::Rotation::Zero,
            sheet: None,
            source: synth_layout::sidecar::OverrideSource::Agent,
            priority: synth_layout::sidecar::OverridePriority::Hard,
            timestamp: None,
            relative_to: None,
            dx: 0.0,
            dy: 0.0,
            layer: layer.map(str::to_string),
        }
    }

    fn sidecar_for(board: &Board, layer: Option<&str>) -> synth_layout::sidecar::SidecarLayout {
        let mut sidecar = synth_layout::sidecar::SidecarLayout::default();
        for component in &board.components {
            let layer = if component.refdes == "TP1" {
                layer
            } else {
                None
            };
            sidecar
                .components
                .insert(component.refdes.clone(), sidecar_entry(10.0, 10.0, layer));
        }
        sidecar
    }

    /// A pinned sidecar placement honours a back-side test point and fits the
    /// envelope to the sidecar outline, not a fixed 100 x 80 mm.
    #[test]
    fn sidecar_placement_keeps_the_layer_and_the_outline() {
        let board = board_from(
            "board \"tp\" {\n  layers 2\n  component U1: mcu \"rp2350\"\n  \
             component TP1: testpoint \"testpoint_pad_1_5\"\n}\n",
        );
        let mut sidecar = sidecar_for(&board, Some("bottom"));
        sidecar.outline = [(0.0, 0.0), (40.0, 0.0), (40.0, 25.0), (0.0, 25.0)]
            .iter()
            .map(|&(x, y)| synth_layout::sidecar::SidecarPoint { x, y })
            .collect();
        let placement = placement_from_sidecar(&board, &sidecar).expect("every part is pinned");
        let tp = board.components.iter().find(|c| c.refdes == "TP1").unwrap();
        let on = |id| {
            placement
                .components
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .layer
        };
        assert_eq!(on(tp.id), synth_geometry::Layer::Bottom);
        assert_eq!(
            placement.board_outline.width_nm(),
            synth_geometry::mm_to_nm(40.0)
        );
        assert_eq!(
            placement.board_outline.height_nm(),
            synth_geometry::mm_to_nm(25.0)
        );
        // Without the sidecar layer the test point stays on top.
        let mut on_top = sidecar_for(&board, None);
        on_top.outline = sidecar.outline;
        let top = placement_from_sidecar(&board, &on_top).unwrap();
        let tp_top = top.components.iter().find(|c| c.id == tp.id).unwrap();
        assert_eq!(tp_top.layer, synth_geometry::Layer::Top);
        // With no outline anywhere the placer has to fit one.
        assert!(placement_from_sidecar(&board, &sidecar_for(&board, None)).is_none());
    }

    /// A pinned sidecar entry is a footprint origin: a part whose origin is
    /// off its courtyard centre (a 2x10 socket's origin is pin 1) exports at
    /// exactly the sidecar's coordinate, as `apply_sidecar_overrides` places
    /// it, not shifted by the origin-to-centre offset.
    #[test]
    fn sidecar_placement_reads_the_sidecar_as_the_footprint_origin() {
        let board = board_from(
            "board \"hdr\" {\n  layers 2\n  outline 60mm x 40mm\n  \
             component J1: connector \"header_2x10_socket\"\n}\n",
        );
        let mut sidecar = synth_layout::sidecar::SidecarLayout::default();
        sidecar
            .components
            .insert("J1".into(), sidecar_entry(30.0, 20.0, None));
        let placement = placement_from_sidecar(&board, &sidecar).expect("every part is pinned");
        let j1 = &board.components[0];
        let placed = &placement.components[0];
        let origin = synth_place::footprint_origin(j1.part.as_ref(), placed);
        assert_eq!(
            (origin.x_nm, origin.y_nm),
            (mm_to_nm(30.0), mm_to_nm(20.0)),
            "the footprint origin must be the sidecar coordinate"
        );
        assert_ne!(
            (placed.center.x_nm, placed.center.y_nm),
            (origin.x_nm, origin.y_nm),
            "a 2x10 socket's courtyard centre is off its pin-1 origin"
        );
    }

    /// A layout file that places every part names footprint origins, as one
    /// that places some does: a header whose origin is pin 1 is exported where
    /// the file puts it, not half its length away.
    #[test]
    fn a_fully_pinned_part_lands_on_the_origin_its_layout_file_names() {
        let board = board_from(
            "board \"hdr\" {\n  layers 2\n  outline 60mm x 40mm\n  component J1: connector \"header_1x8\"\n}\n",
        );
        let part = board.components[0].part.as_ref();
        let offset = synth_layout::pcb_courtyard_geometry_for_part(part.expect("part")).0;
        for rotation in [synth_layout::Rotation::Zero, synth_layout::Rotation::Ninety] {
            for layer in [None, Some("bottom")] {
                let mut sidecar = synth_layout::sidecar::SidecarLayout::default();
                let mut entry = sidecar_entry(30.0, 20.0, layer);
                entry.rotation = rotation;
                sidecar.components.insert("J1".to_string(), entry);
                let placement =
                    placement_from_sidecar(&board, &sidecar).expect("every part is pinned");
                assert_eq!(
                    synth_place::footprint_origin(part, &placement.components[0]),
                    Point::new(mm_to_nm(30.0), mm_to_nm(20.0)),
                    "courtyard offset {offset:?}, {rotation:?}, {layer:?}"
                );
            }
        }
    }

    fn outline_area_nm2(placement: &synth_place::Placement) -> u64 {
        u64::try_from(placement.board_outline.width_nm().max(0)).unwrap()
            * u64::try_from(placement.board_outline.height_nm().max(0)).unwrap()
    }

    /// A stranded hard edge connector is a contract violation, not a cheaper
    /// shape: the export must keep the connector on its declared edge even
    /// when the stranded arrangement leaves less dead space.
    /// A board split over several sheets puts a power-rail label on one sheet only; the
    /// symbol library is built from the labels of all of them, not the first sheet's.
    #[test]
    fn the_symbol_library_defines_a_rail_label_that_only_a_later_sheet_uses() {
        let board = board_from(
            r#"board "b" { layers 2
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0805" value "10uF"
                connect U1.vout -> C1.p1
                connect U1.gnd -> C1.p2
            }"#,
        );
        let layout = synth_layout::layout(&board);
        let mut flag = layout
            .power_flags
            .first()
            .expect("the regulator board has a power flag")
            .clone();
        flag.label = "ONLY_ON_SHEET_TWO".to_string();
        let mut first = layout.clone();
        first.power_flags.clear();
        let mut second = layout;
        second.power_flags = vec![flag];
        let sheets = vec![
            synth_layout::sheets::SheetLayout {
                name: None,
                layout: first,
            },
            synth_layout::sheets::SheetLayout {
                name: Some("B".to_string()),
                layout: second,
            },
        ];
        let library =
            symbol_lib::build_library(&board, &library_layout(&sheets)).to_string_pretty();
        assert!(
            library.contains("ONLY_ON_SHEET_TWO"),
            "the library must define the label of a later sheet's power flag"
        );
        let first_sheet_only =
            symbol_lib::build_library(&board, &sheets[0].layout).to_string_pretty();
        assert!(!first_sheet_only.contains("ONLY_ON_SHEET_TWO"));
    }

    #[test]
    fn a_stranded_edge_connector_loses_to_a_flush_one_despite_dead_cells() {
        let board = edge_candidate_board(true, true);
        let flush = edge_candidate_placement(&board, 57.8);
        let stranded = edge_candidate_placement(&board, 20.0);
        let flush_key = placement_key(&board, &flush);
        let stranded_key = placement_key(&board, &stranded);

        assert_eq!(flush_key.0, 0, "the flush candidate must be legal");
        assert_eq!(flush_key.0, stranded_key.0, "legality does not decide");
        assert_eq!(flush_key.1, 0, "the flush connector keeps its edge");
        assert_eq!(stranded_key.1, 1, "the stranded connector breaks it");
        assert!(
            stranded_key.4 < flush_key.4,
            "the stranded shape has less dead space ({} vs {}), so the contract \
             term is what rejects it",
            stranded_key.4,
            flush_key.4
        );
        assert!(
            flush_key < stranded_key,
            "the flush candidate must rank first"
        );
    }

    /// On a dense board whose hard edge hint fixes the rim, the shape term is
    /// dead cells plus a quarter of the box; a sparse board, or a dense one
    /// without a hard edge hint, keeps the box alone.
    #[test]
    fn the_shape_term_counts_dead_cells_only_on_a_pinned_dense_board() {
        for (hint, dense, dead_driven) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
        ] {
            let board = edge_candidate_board(hint, dense);
            let placement = edge_candidate_placement(&board, 57.8);
            let area_nm2 = outline_area_nm2(&placement);
            let size = placement_key(&board, &placement).4;
            let expected = if dead_driven {
                synth_place::dead_cells(&board, &placement) * 4 + area_nm2 / 1_000_000_000_000
            } else {
                area_nm2
            };
            assert_eq!(
                size, expected,
                "hint={hint} dense={dense}: the shape term must match its guard"
            );
        }
    }

    /// The dead-cell term is what orders two legal dense candidates that
    /// share the same box and the same connector contracts.
    #[test]
    fn a_dense_board_ranks_two_flush_candidates_by_dead_cells() {
        let board = edge_candidate_board(true, true);
        let edge = edge_candidate_placement(&board, 57.8);
        let inset = edge_candidate_placement(&board, 52.0);
        let edge_key = placement_key(&board, &edge);
        let inset_key = placement_key(&board, &inset);

        assert_eq!(edge_key.0, inset_key.0, "legality does not decide");
        assert_eq!(edge_key.1, inset_key.1, "both stay in the edge band");
        let edge_dead = synth_place::dead_cells(&board, &edge);
        let inset_dead = synth_place::dead_cells(&board, &inset);
        assert_ne!(edge_dead, inset_dead, "the two shapes must differ");
        assert_eq!(
            edge_key < inset_key,
            edge_dead < inset_dead,
            "dead cells decide the dense shape term: {edge_dead} vs {inset_dead}"
        );
    }

    #[test]
    fn a_class_impedance_target_sets_the_project_class_width() {
        // A class with an `impedance` and no `trace_width` is written at the
        // width the declared stackup gives for the target, not the default:
        // the project file is the copy KiCad 7+ enforces. IPC-2141 over
        // 0.1 mm er 4.3 with 0.035 mm copper gives 0.1456 mm for 50 ohm.
        let board = board_from(
            r#"board "b" {
                layers 4
                stackup {
                    copper 0.035mm
                    insulator 0.1mm er 4.3
                    copper 0.035mm
                    insulator 1.0mm er 4.4
                    copper 0.035mm
                    insulator 0.1mm er 4.3
                    copper 0.035mm
                }
                netclass "RF50" { impedance 50ohm }
                component U1: antenna "ant_chip_2g4"
                component C1: capacitor "c_generic_0402" value "1pF"
                connect U1.feed -> C1.p1 as "RF_FEED" class "RF50"
            }"#,
        );
        let settings = build_net_settings(&board, std::iter::empty());
        let rf = settings["classes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "RF50")
            .expect("RF50 class");
        let width = rf["track_width"].as_f64().unwrap();
        assert!((width - 0.1456).abs() < 0.0005, "RF50 width {width}");
    }

    /// absmach/synth#571 review: a class that declares an impedance target and
    /// a current is never written narrower than the current needs. 1 A on 1 oz
    /// needs about 0.30 mm, wider than the 0.1456 mm 50 ohm trace, so the
    /// class takes the current's width (and `E-SYNTH-NETCLASS-002` reports the
    /// conflict at validate); 100 mA fits inside the 50 ohm width, which stays.
    #[test]
    fn a_class_with_impedance_and_current_is_never_narrower_than_its_current_needs() {
        let width_for = |current: &str| {
            let board = board_from(&format!(
                r#"board "b" {{
                    layers 4
                    stackup {{
                        copper 0.035mm
                        insulator 0.1mm er 4.3
                        copper 0.035mm
                        insulator 1.0mm er 4.4
                        copper 0.035mm
                        insulator 0.1mm er 4.3
                        copper 0.035mm
                    }}
                    netclass "RF50" {{ impedance 50ohm current {current} }}
                    component U1: antenna "ant_chip_2g4"
                    component C1: capacitor "c_generic_0402" value "1pF"
                    connect U1.feed -> C1.p1 as "RF_FEED" class "RF50"
                }}"#
            ));
            let settings = build_net_settings(&board, std::iter::empty());
            settings["classes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == "RF50")
                .expect("RF50 class")["track_width"]
                .as_f64()
                .unwrap()
        };
        let carried = width_for("100mA");
        assert!(
            (carried - 0.1456).abs() < 0.0005,
            "RF50 at 100 mA: {carried}"
        );
        let widened = width_for("1A");
        assert!(
            widened > 0.25,
            "RF50 at 1 A kept {widened} mm, below its current's need"
        );
    }

    /// A class that declares only a current is written at the IPC-2221 width
    /// that current needs, which is the width the router draws its nets at:
    /// 1.5 A on 1 oz copper needs about 0.55 mm, not KiCad's 0.2 mm default.
    #[test]
    fn a_class_with_only_a_current_is_written_at_the_width_it_needs() {
        let board = board_from(
            r#"board "b" {
                layers 2
                netclass "PWR" { current 1.5A }
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0805" value "10uF"
                connect U1.vout -> C1.p1 as "VOUT" class "PWR"
            }"#,
        );
        let class = board
            .netclasses
            .iter()
            .find(|class| class.name == "PWR")
            .expect("PWR class");
        let needed = synth_geometry::nm_to_mm(
            synth_drc::class_ampacity_width_nm(&board, class).expect("a width for 1.5 A"),
        );
        let settings = build_net_settings(&board, std::iter::empty());
        let written = settings["classes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "PWR")
            .expect("PWR class")["track_width"]
            .as_f64()
            .unwrap();
        assert!(needed > 0.5, "1.5 A needs {needed} mm");
        assert!(
            (written - needed).abs() < 1e-6,
            "written {written} mm, needs {needed} mm"
        );
    }

    /// absmach/synth#571 review: the impedance width is derived against the
    /// board's own manufacturer floor, not JLC's. The 50 ohm trace over this
    /// stackup is 0.1456 mm: legal on JLC (0.127 mm floor), below PCBWay's
    /// 0.15 mm. On PCBWay the target is unreachable, so no width is derived
    /// and both the router and the project file stay at or above 0.15 mm.
    #[test]
    fn an_impedance_width_is_never_derived_below_the_boards_manufacturer_floor() {
        let board_for = |manufacturer: &str| {
            board_from(&format!(
                r#"board "b" {{
                    layers 4
                    manufacturer "{manufacturer}"
                    stackup {{
                        copper 0.035mm
                        insulator 0.1mm er 4.3
                        copper 0.035mm
                        insulator 1.0mm er 4.4
                        copper 0.035mm
                        insulator 0.1mm er 4.3
                        copper 0.035mm
                    }}
                    netclass "RF50" {{ impedance 50ohm }}
                    component U1: antenna "ant_chip_2g4"
                    component C1: capacitor "c_generic_0402" value "1pF"
                    connect U1.feed -> C1.p1 as "RF_FEED" class "RF50"
                }}"#
            ))
        };
        let rf50 = |board: &Board| {
            board
                .netclasses
                .iter()
                .find(|c| c.name == "RF50")
                .expect("RF50 class")
                .clone()
        };
        let project_width = |board: &Board| {
            build_net_settings(board, std::iter::empty())["classes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == "RF50")
                .expect("RF50 class")["track_width"]
                .as_f64()
                .unwrap()
        };

        let jlc = board_for("jlcpcb");
        let derived = crate::pcb::class_width_mm(&jlc, &rf50(&jlc)).expect("JLC reaches 50 ohm");
        assert!((derived - 0.1456).abs() < 0.0005, "JLC width {derived}");

        let pcbway = board_for("pcbway");
        assert_eq!(
            crate::pcb::class_width_mm(&pcbway, &rf50(&pcbway)),
            None,
            "a width below PCBWay's 0.15 mm floor must not be derived"
        );
        let router = crate::pcb::declared_trace_width_mm(&rf50(&pcbway), &pcbway);
        assert!(router >= 0.15 - 1e-9, "PCBWay router width {router}");
        let project = project_width(&pcbway);
        assert!(project >= 0.15 - 1e-9, "PCBWay project width {project}");
    }

    /// The derivation floors honour a coarser fab and keep a finer one at
    /// `jlc-standard`'s, so the HDI boards already routed keep their derived
    /// pair geometry (`ice40-hdmi-node`'s 100 ohm pairs stay 0.127 mm).
    #[test]
    fn impedance_derivation_floors_take_the_stricter_of_jlc_and_the_boards_fab() {
        let floors = |manufacturer: &str, layers: u32| {
            let board = board_from(&format!(
                r#"board "b" {{
                    layers {layers}
                    manufacturer "{manufacturer}"
                    component R1: resistor "r_generic_0603"
                }}"#
            ));
            let (width, gap) =
                synth_drc::ManufacturerProfile::impedance_derivation_floors_nm(&board);
            (
                synth_geometry::nm_to_mm(width),
                synth_geometry::nm_to_mm(gap),
            )
        };
        assert_eq!(floors("jlcpcb", 4), (0.127, 0.127));
        assert_eq!(floors("pcbway", 4), (0.15, 0.15));
        assert_eq!(floors("jlc-advanced", 6), (0.127, 0.127));
        assert_eq!(floors("jlc-hdi", 6), (0.127, 0.127));
    }

    #[test]
    fn net_settings_colours_i2c_and_power_classes() {
        let board = board_from(
            r#"board "b" {
                component U1: mcu "stm32f103c8"
                component U2: sensor "bme680_env"
                component R1: resistor "r_generic_0603" value "4.7k"
                component R2: resistor "r_generic_0603" value "4.7k"
                connect U1.pb6 -> U2.scl
                connect U1.pb6 -> R1.p1
                connect R1.p2 -> U2.vdd
                connect U1.pb7 -> U2.sda
                connect U1.pb7 -> R2.p1
                connect R2.p2 -> U2.vdd
                connect U2.vdd -> U1.vdd
                connect U1.vss -> U2.gnd
            }"#,
        );
        let settings = build_net_settings(&board, std::iter::once(&synth_layout::layout(&board)));
        let classes = settings["classes"].as_array().unwrap();
        let names: Vec<&str> = classes
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"I2C"), "I2C class missing: {names:?}");
        assert!(names.contains(&"Power"), "Power class missing: {names:?}");
        assert!(names.contains(&"Default"), "Default always present");
        // Deterministic palette hue, rgba-encoded.
        let i2c = classes
            .iter()
            .find(|c| c["name"] == "I2C")
            .expect("I2C class");
        assert_eq!(i2c["schematic_color"], "rgba(0, 114, 178, 1.000)");
        assert_eq!(i2c["pcb_color"], i2c["schematic_color"]);
        // Every SCL/SDA net is assigned to I2C.
        let assignments = settings["netclass_assignments"].as_object().unwrap();
        assert!(
            assignments.values().any(|v| v == "I2C"),
            "an I2C net must be assigned: {assignments:?}"
        );
    }

    /// A net the schematic draws as a plain wire has no label for KiCad to know
    /// it by, but the board names it, and the router reads classes by that name.
    #[test]
    fn a_net_with_no_label_is_still_assigned_its_class() {
        let board = board_from(
            r#"board "b" {
                netclass "BIG" { trace_width 0.8mm }
                component J1: connector "jst_xh_2pin"
                component R1: resistor "r_generic_0603" value "1k"
                net "VIN_RAW" class "BIG" { J1.p1 R1.p1 }
            }"#,
        );
        let settings = build_net_settings(&board, std::iter::empty());
        let assignments = settings["netclass_assignments"].as_object().unwrap();
        assert_eq!(
            assignments.get("VIN_RAW"),
            Some(&json!("BIG")),
            "{assignments:?}"
        );
    }

    /// End-to-end: a project file carrying `net_settings` alongside its
    /// schematic must load in `kicad-cli` (it reads the project for
    /// net-class colours). Skips when KiCad is not installed.
    #[test]
    fn project_with_net_settings_loads_in_kicad() {
        let board = board_from(
            r##"board "b" {
                netclass "PWR" {
                    trace_width 0.5mm
                    color "#c2410c"
                }
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0805" value "10uF"
                component C2: capacitor "c_generic_0805" value "10uF"
                connect U1.vout -> C1.p1
                connect U1.gnd -> C1.p2
                connect U1.vout -> C2.p1 as "PWR"
                connect U1.gnd -> C2.p2
            }"##,
        );
        let dir = std::env::temp_dir().join(format!("synth-b1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stem = sanitize_filename(&board.name);
        let project = crate::uuid_v5::project_namespace(&board.name);
        let sch = crate::schematic::build_schematic(&board, &project).to_string_pretty();
        let sch_path = dir.join(format!("{stem}.kicad_sch"));
        std::fs::write(&sch_path, &sch).unwrap();
        let pro = serde_json::to_string_pretty(&json!({
            "meta": { "filename": format!("{stem}.kicad_pro"), "version": 3,
                      "uuid": project.to_string() },
            "net_settings": build_net_settings(&board, std::iter::once(&synth_layout::layout(&board))),
            "sheets": [],
        }))
        .unwrap();
        std::fs::write(dir.join(format!("{stem}.kicad_pro")), &pro).unwrap();

        let erc = crate::run_kicad_erc(&sch_path);
        match erc.evidence.reason {
            Some(synth_diagnostics::UnknownReason::NotInstalled) => {
                eprintln!("kicad-cli not installed; skipping net_settings load test");
            }
            Some(_) => panic!(
                "project with net_settings must load: {}",
                erc.evidence.summary_line()
            ),
            None => {}
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn net_settings_honours_declared_colour() {
        let board = board_from(
            r##"board "b" {
                netclass "PWR" {
                    trace_width 0.5mm
                    clearance 0.2mm
                    color "#c2410c"
                }
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0805" value "10uF"
                component C2: capacitor "c_generic_0805" value "10uF"
                connect U1.vout -> C1.p1
                connect U1.gnd -> C1.p2
                connect U1.vout -> C2.p1 as "PWR"
                connect U1.gnd -> C2.p2
            }"##,
        );
        let settings = build_net_settings(&board, std::iter::once(&synth_layout::layout(&board)));
        let classes = settings["classes"].as_array().unwrap();
        let pwr = classes
            .iter()
            .find(|c| c["name"] == "PWR")
            .expect("declared PWR class present");
        assert_eq!(pwr["schematic_color"], "rgba(194, 65, 12, 1.000)");
        // Declared width/clearance flow through.
        assert_eq!(pwr["track_width"], 0.5);
        assert_eq!(pwr["clearance"], 0.2);
    }

    /// KiCad checks copper against the board edge and against holes with rules
    /// that default to 0.5 mm and 0.25 mm, and `kicad-cli` does not read them
    /// from the project file: they go in as custom rules, from the profile the
    /// board's manufacturer resolves to. An NPTH hole is an edge to KiCad, so it
    /// gets its own rule at the profile's hole-to-copper figure.
    /// A rail with no declared current is routed at the width the current its
    /// parts draw needs: six microcontrollers on 3.3 V draw 0.9 A, which needs
    /// more than KiCad's 0.2 mm default. A rail whose parts draw little gets no
    /// rule, nor does one whose class states its current.
    #[test]
    fn a_rail_is_routed_at_the_width_its_parts_draw_needs() {
        let source = |class: &str| {
            format!(
                r#"board "b" {{
                    layers 2
                    {class}
                    component J1: connector "micro_usb_b"
                    component U1: regulator "ams1117_3v3"
                    component U2: mcu "stm32f103c8"
                    component U3: mcu "stm32f103c8"
                    component U4: mcu "stm32f103c8"
                    component U5: mcu "stm32f103c8"
                    component U6: mcu "stm32f103c8"
                    component U7: mcu "stm32f103c8"
                    net "+5V" {{ J1.vbus U1.vin }}
                    net "+3V3" {{ U1.vout U2.vdd U3.vdd U4.vdd U5.vdd U6.vdd U7.vdd }}
                    net "GND" {{ J1.gnd U1.gnd U2.vss U3.vss U4.vss U5.vss U6.vss U7.vss }}
                }}"#
            )
        };
        let board = board_from(&source(""));
        let rules = design_rules(&manufacturer_profile(&board), &board);
        let needed = synth_geometry::nm_to_mm(synth_drc::current_width_nm(&board, 900_000));
        assert!(needed > 0.2, "0.9 A needs {needed} mm");
        for rail in ["+3V3", "+5V"] {
            assert!(
                rules.contains(&format!(
                    "(rule \"net {rail} current\"\n  (constraint track_width (min 0.1mm) (opt {needed:.3}mm))\n  (condition \"A.NetName == '{rail}'\"))"
                )),
                "{rail}: {rules}"
            );
        }
        assert!(!rules.contains("net GND current"), "{rules}");

        let declared = board_from(
            &source(r#"netclass "P" { current 2A }"#)
                .replace(r#"net "+3V3" {"#, r#"net "+3V3" class "P" {"#),
        );
        let rail = declared
            .nets
            .iter()
            .find(|net| net.name == "+3V3")
            .expect("+3V3");
        assert_eq!(rail.netclass.as_deref(), Some("P"));
        assert_eq!(rail.endpoints.len(), 7);
        let rules = design_rules(&manufacturer_profile(&declared), &declared);
        assert!(
            !rules.contains("net +3V3 current"),
            "the class says: {rules}"
        );
    }

    #[test]
    fn custom_rules_come_from_the_profile_not_from_literals() {
        let profile = synth_drc::ManufacturerProfile::from_toml_str(
            "name = \"t\"\nmin_trace_width_mm = 0.11\nmin_copper_clearance_mm = 0.12\n\
             min_copper_to_edge_mm = 0.77\nmin_drill_diameter_mm = 0.3\n\
             min_annular_ring_mm = 0.13\nmin_drill_to_copper_mm = 0.33\n",
        )
        .unwrap();
        let rules = design_rules(&profile, &board_from(r#"board "b" { layers 2 }"#));
        for expected in [
            "(constraint edge_clearance (min 0.77mm))",
            "(constraint hole_clearance (min 0.33mm))",
            "(constraint edge_clearance (min 0.33mm))\n  (condition \"A.Pad_Type == 'NPTH, mechanical'\")",
        ] {
            assert!(rules.contains(expected), "{expected}\n{rules}");
        }
    }

    /// A `netclass { layers … }` pin becomes one rule per copper layer the
    /// class may not use, plus a via ban when it keeps to a single layer.
    #[test]
    fn a_layer_pin_is_written_as_custom_rules() {
        let profile = synth_drc::ManufacturerProfile::jlc_standard();
        let one = design_rules(
            &profile,
            &board_from(r#"board "b" { layers 4 netclass "ETH" { layers "F.Cu" } }"#),
        );
        for layer in ["In1.Cu", "In2.Cu", "B.Cu"] {
            assert!(
                one.contains(&format!(
                    "(rule \"netclass ETH stays off {layer}\"\n  (layer \"{layer}\")\n  \
                     (condition \"A.NetClass == 'ETH'\")\n  (constraint disallow track))"
                )),
                "{layer}\n{one}"
            );
        }
        assert!(!one.contains("stays off F.Cu"), "{one}");
        assert!(one.contains("(constraint disallow via)"), "{one}");

        let outer = design_rules(
            &profile,
            &board_from(r#"board "b" { layers 4 netclass "ETH" { layers "F.Cu", "B.Cu" } }"#),
        );
        assert!(outer.contains("stays off In1.Cu") && !outer.contains("stays off B.Cu"));
        assert!(
            !outer.contains("disallow via"),
            "two layers may be joined: {outer}"
        );

        let free = design_rules(
            &profile,
            &board_from(r#"board "b" { layers 4 netclass "X" { } }"#),
        );
        assert!(!free.contains("netclass"), "{free}");
    }

    /// A netclass length/skew budget and a diff pair's skew budget have no
    /// net-class field, so they are written as KiCad custom rules.
    #[test]
    fn length_and_skew_budgets_are_written_as_custom_rules() {
        let rules = design_rules(
            &synth_drc::ManufacturerProfile::jlc_standard(),
            &board_from(
                r#"board "b" { layers 4
                   netclass "USB" { max_length 50mm max_skew 0.15mm }
                   diff_pair USB_DP USB_DN { max_skew 0.15mm } }"#,
            ),
        );
        assert!(
            rules.contains(
                "(rule \"netclass USB length\"\n  (constraint length (min 0mm) (max 50mm))\n  (condition \"A.NetClass == 'USB'\"))"
            ),
            "{rules}"
        );
        assert!(
            rules.contains(
                "(rule \"netclass USB skew\"\n  (constraint skew (max 0.15mm))\n  (condition \"A.NetClass == 'USB'\"))"
            ),
            "{rules}"
        );
        assert!(
            rules.contains(
                "(rule \"diff pair USB_DP/USB_DN skew\"\n  (constraint skew (max 0.15mm))\n  (condition \"A.NetName == 'USB_DP' || A.NetName == 'USB_DN'\"))"
            ),
            "{rules}"
        );
    }

    /// A declared pair with no budget anywhere still tells the router and
    /// KiCad to keep its halves even, as a warning. A class budget stands alone.
    #[test]
    fn a_pair_without_a_budget_gets_a_default_skew_warning() {
        let rules = |class: &str| {
            design_rules(
                &synth_drc::ManufacturerProfile::jlc_standard(),
                &board_from(&format!(
                    r#"board "b" {{ layers 4
                       component R1: resistor "r_generic_0603"
                       netclass "USB" {{ {class} }}
                       net "USB_DP" class "USB" {{ R1.p1 }}
                       net "USB_DN" class "USB" {{ R1.p2 }}
                       diff_pair USB_DP USB_DN {{ impedance 90ohm }} }}"#
                )),
            )
        };
        let plain = rules("max_length 50mm");
        assert!(
            plain.contains(
                "(rule \"diff pair USB_DP/USB_DN skew\"\n  (severity warning)\n  (constraint skew (max 0.25mm))\n  (condition \"A.NetName == 'USB_DP' || A.NetName == 'USB_DN'\"))"
            ),
            "{plain}"
        );
        let budget = rules("max_skew 0.5mm");
        assert!(!budget.contains("diff pair USB_DP"), "{budget}");
    }

    /// A via-in-pad tier states the guide's land for a filled and capped via
    /// as a rule of its own, so KiCad does not hold it to the plain via ring
    /// floor the project states board-wide. A tier without via-in-pad gets no
    /// such rule.
    #[test]
    fn a_via_in_pad_tier_exports_the_filled_via_rule_and_a_plain_tier_does_not() {
        let source = r#"board "b" { layers 6
            requires via_in_pad
            component U1: fpga "ice40hx4k_bg121" { escape { method underpad } }
            component U2: fpga "ice40hx4k_bg121" { escape { off } }
            net "SIG" { U1.iot_225 } }"#;
        let mut board = board_from(source);
        board.manufacturer = Some("jlc-advanced".to_string());
        let area_pads = crate::pcb::via_in_pad_rule_pads(&board);
        assert!(
            !area_pads.is_empty(),
            "the declared under-pad part has copper pads"
        );
        assert!(
            area_pads
                .iter()
                .all(|pad| pad.area_name.starts_with("via-in-pad U1 pad ")),
            "only the component with an under-pad escape gets rule areas: {:?}",
            area_pads
                .iter()
                .map(|pad| &pad.area_name)
                .collect::<Vec<_>>()
        );
        let advanced = design_rules(&synth_drc::ManufacturerProfile::jlc_advanced(), &board);
        assert!(
            advanced.contains("(constraint annular_width (min 0.075mm))"),
            "{advanced}"
        );
        assert!(
            advanced.contains("A.enclosedByArea('via-in-pad U1 pad"),
            "{advanced}"
        );
        assert!(
            !advanced.contains("insideCourtyard('U1')"),
            "the drill exception must not cover the whole footprint courtyard: {advanced}"
        );
        assert!(
            advanced.contains(
                "(constraint via_diameter (min 0.3mm))\n  (constraint hole_size (min 0.15mm))"
            ),
            "JLCPCB's 0.15 mm hole, for the filled via only: {advanced}"
        );
        let filled = design_rules(&synth_drc::ManufacturerProfile::jlc_filled_via(), &board);
        assert!(
            filled.contains("(constraint via_diameter (min 0.35mm))"),
            "{filled}"
        );
        assert!(
            !filled.contains("hole_size"),
            "a tier with one hole floor states it once, board-wide: {filled}"
        );
        assert!(
            !advanced.contains("enclosedByArea('via-in-pad U2"),
            "a part that does not escape under its pads has no filled via area: {advanced}"
        );
        let placement = synth_place::place(&board).expect("place BGA footprints");
        let first_pad = area_pads.first().expect("under-pad rule pad");
        let component = board.component(first_pad.component_id).expect("component");
        let part = component.part.as_ref().expect("part");
        let placed = placement
            .components
            .iter()
            .find(|placed| placed.id == first_pad.component_id)
            .expect("placement");
        let origin = synth_place::footprint_origin(Some(part), placed);
        let (dx, dy) = synth_place::footprint_board_offset(first_pad.pad.center_mm, placed);
        let pad_center = synth_geometry::Point::new(origin.x_nm + dx, origin.y_nm + dy);
        let mut routing = synth_pcb::Routing::default();
        for at in [
            pad_center,
            synth_geometry::Point::new(pad_center.x_nm + 500_000, pad_center.y_nm),
        ] {
            routing.vias.push(synth_pcb::Via {
                net: board.nets[0].id,
                at,
                drill_nm: 150_000,
                pad_diameter_nm: 300_000,
            });
        }
        let pcb = crate::pcb::build_pcb(
            &board,
            &placement,
            &routing,
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .expect("export PCB")
        .to_string_pretty();
        assert!(pcb.contains("(name \"via-in-pad U1 pad "), "{pcb}");
        assert!(!pcb.contains("(name \"via-in-pad U2 pad "), "{pcb}");
        if std::process::Command::new("kicad-cli")
            .arg("version")
            .output()
            .is_ok()
        {
            let dir = std::env::temp_dir()
                .join(format!("synth-via-in-pad-rule-area-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp directory");
            let pcb_path = dir.join("via-in-pad.kicad_pcb");
            let rules_path = dir.join("via-in-pad.kicad_dru");
            std::fs::write(&pcb_path, &pcb).expect("write test PCB");
            std::fs::write(&rules_path, kicad_design_rules(&board)).expect("write test rules");
            let result = std::process::Command::new("kicad-cli")
                .args(["pcb", "drc", "--format", "json", "--output"])
                .arg(dir.join("drc.json"))
                .arg(&pcb_path)
                .output()
                .expect("run KiCad DRC");
            let report = std::fs::read_to_string(dir.join("drc.json")).expect("read DRC report");
            let _ = std::fs::remove_dir_all(&dir);
            assert!(
                result.status.success(),
                "KiCad must parse the generated pad areas and matching rule: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let report: serde_json::Value = serde_json::from_str(&report).expect("parse DRC JSON");
            let violations = report["violations"].as_array().expect("DRC violations");
            for kind in ["via_diameter", "drill_out_of_range", "annular_width"] {
                let at_pad = violations.iter().any(|violation| {
                    violation["type"] == kind
                        && violation["items"].as_array().is_some_and(|items| {
                            items.iter().any(|item| {
                                item["description"]
                                    .as_str()
                                    .is_some_and(|description| description.starts_with("Via [SIG]"))
                                    && item["pos"]["x"] == 2.5
                                    && item["pos"]["y"] == 2.5
                            })
                        })
                });
                assert!(
                    !at_pad,
                    "{kind} must be relaxed for the via enclosed by its pad area"
                );
                let outside = violations.iter().any(|violation| {
                    violation["type"] == kind
                        && violation["items"].as_array().is_some_and(|items| {
                            items.iter().any(|item| {
                                item["description"]
                                    .as_str()
                                    .is_some_and(|description| description.starts_with("Via [SIG]"))
                                    && item["pos"]["x"] == 3.0
                                    && item["pos"]["y"] == 2.5
                            })
                        })
                });
                assert!(
                    outside,
                    "{kind} must remain enforced for a fine via outside the pad"
                );
            }
        }
        let undeclared = design_rules(
            &synth_drc::ManufacturerProfile::jlc_advanced(),
            &board_from(r#"board "b" { layers 6 }"#),
        );
        assert!(
            !undeclared.contains("filled and capped via in pad"),
            "a board that declares no under-pad escape keeps the plain floor: {undeclared}"
        );
        let standard = design_rules(
            &synth_drc::ManufacturerProfile::jlc_standard(),
            &board_from(source),
        );
        assert!(
            !standard.contains("filled and capped via in pad"),
            "{standard}"
        );
        // An escape alone buys the process nothing: no one fills or caps a via the
        // board did not require via-in-pad for, so the ring floor stands.
        let no_requirement = design_rules(
            &synth_drc::ManufacturerProfile::jlc_advanced(),
            &board_from(
                r#"board "b" { layers 6
                component U1: fpga "ice40hx4k_bg121" { escape { method underpad } } }"#,
            ),
        );
        assert!(
            !no_requirement.contains("filled and capped via in pad"),
            "a board that does not require via-in-pad keeps the plain floor: {no_requirement}"
        );
    }

    /// The router resolves the board's declared manufacturer, so the exported
    /// clearances must too: an OSH Park board is routed to 0.125 mm, and a class
    /// exported at the JLCPCB 0.127 mm would be tighter than the router worked to.
    #[test]
    fn class_clearance_follows_the_boards_manufacturer() {
        let board = board_from(
            r#"board "b" {
                manufacturer "oshpark"
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0805" value "10uF"
                connect U1.vout -> C1.p1
                connect U1.gnd -> C1.p2
            }"#,
        );
        let settings = build_net_settings(&board, std::iter::once(&synth_layout::layout(&board)));
        for class in settings["classes"].as_array().unwrap() {
            assert_eq!(
                class["clearance"].as_f64().unwrap(),
                0.125,
                "{}",
                class["name"]
            );
        }
    }

    /// The hole of a part's lead needs more copper round it than a via:
    /// JLCPCB's 0.18 mm on two layers and 0.15 mm on four or more, against a
    /// 0.125 mm via ring. Board Setup carries the via's, so the part hole's
    /// is a rule of its own, and a fabricator with one figure gets none.
    #[test]
    fn the_ring_of_a_parts_plated_hole_is_its_own_rule() {
        let rule = |source: &str| {
            let board = board_from(source);
            let rules = kicad_design_rules(&board);
            rules
                .split("(rule ")
                .find(|rule| rule.contains("manufacturer ring around a part's plated hole"))
                .map(str::to_string)
        };
        let two = rule(r#"board "b" { layers 2 }"#).expect("two-layer rule");
        assert!(
            two.contains("(constraint annular_width (min 0.1795mm))"),
            "{two}"
        );
        assert!(two.contains("A.Pad_Type == 'Through-hole'"), "{two}");
        let four = rule(r#"board "b" { layers 4 }"#).expect("four-layer rule");
        assert!(
            four.contains("(constraint annular_width (min 0.1495mm))"),
            "{four}"
        );
        assert_eq!(
            rule(r#"board "b" { manufacturer "pcbway" layers 2 }"#),
            None
        );
    }

    /// A class with no declared clearance gets the manufacturer minimum the
    /// router and the DRC profile use, not KiCad's 0.2 mm default: KiCad
    /// checks the larger class clearance, so 0.2 mm flags copper the router
    /// legally placed 0.127 mm apart.
    #[test]
    fn classes_without_a_declared_clearance_use_the_manufacturer_minimum() {
        let board = board_from(
            r#"board "b" {
                netclass "FAST" { trace_width 0.3mm }
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0805" value "10uF"
                connect U1.vout -> C1.p1
                connect U1.gnd -> C1.p2
            }"#,
        );
        let settings = build_net_settings(&board, std::iter::once(&synth_layout::layout(&board)));
        let minimum = 0.127;
        for class in settings["classes"].as_array().unwrap() {
            assert_eq!(
                class["clearance"].as_f64().unwrap(),
                minimum,
                "class {} must not exceed the {minimum} mm the router uses",
                class["name"]
            );
        }
    }

    /// A plane pad with no room for a stitching via is the router's to
    /// connect. It must not stop the export, nor go unmentioned.
    #[test]
    fn a_plane_pad_with_no_room_for_a_via_is_a_warning() {
        const SOURCE: &str = r#"board "tight" {
  layers 4
  netclass "PWR" { trace_width 0.3mm clearance 0.2mm plane layers "F.Cu", "In2.Cu", "B.Cu" }
  component R1: resistor "r_generic_0603" value "10k"
  power "+5V" 5v class "PWR" { R1.p1 }
  power "GND" 0v { R1.p2 }
}
"#;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
        let parsed = synth_parser::parse(SOURCE, "tight.synth");
        let board = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "tight.synth")
            .board
            .expect("board");
        // A board so small that every position beside the pad is too close to
        // its edge.
        let placement = synth_place::Placement {
            board_outline: Rect::from_center_half_extents(
                Point::new(0, 0),
                mm_to_nm(1.8),
                mm_to_nm(1.0),
            ),
            components: vec![synth_place::ComponentPlacement {
                id: board.components[0].id,
                center: Point::new(0, 0),
                rotation: Rotation::Zero,
                layer: synth_geometry::Layer::Top,
            }],
        };
        let built = pcb::build_pcb_with(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
            None,
        )
        .expect("a pad with no room does not stop the export");
        assert!(
            built.pcb.to_string_pretty().contains("(net_name \"+5V\")"),
            "the plane is still poured"
        );
        let warning = unstitched_diagnostic(&board, &built.unstitched).expect("a warning");
        assert!(format!("{warning:?}").contains("net `+5V`"), "{warning:?}");
        assert!(unstitched_diagnostic(&board, &[]).is_none());
    }

    /// A finished board larger than the placer's largest is judged with its
    /// outline lifted, and every part where that board has it. The placer
    /// used to run all the same and refuse the board for its size.
    #[test]
    fn a_complete_imported_layout_of_any_size_is_kept_without_an_outline() {
        use std::fmt::Write as _;
        use synth_layout::sidecar::{OverridePriority, OverrideSource, SidecarPlacement};

        const PARTS: usize = 60;
        const STEP_MM: f64 = 60.0;
        let mut source = String::from("board \"large\" {\n  layers 2\n");
        for i in 0..PARTS {
            let _ = writeln!(source, "  component U{i}: mcu \"atmega328p\"");
        }
        source.push('}');
        let board = board_from(&source);
        assert!(board.outline.is_none());

        let mut layout = synth_layout::sidecar::SidecarLayout::default();
        #[allow(clippy::cast_precision_loss)] // a few hundred parts
        let spot = |i: usize| ((i % 10) as f64 * STEP_MM, (i / 10) as f64 * STEP_MM);
        for i in 0..PARTS {
            let (x, y) = spot(i);
            layout.components.insert(
                format!("U{i}"),
                SidecarPlacement {
                    x,
                    y,
                    rotation: synth_layout::Rotation::Zero,
                    sheet: None,
                    source: OverrideSource::Imported,
                    priority: OverridePriority::Hard,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                    layer: None,
                },
            );
        }
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("large.placement.layout.toml");
        layout.save_to_file_sorted(&path).expect("the sidecar");

        let placement = place_for_export(&board, Some(&path), false).expect("kept as it is");
        let at = |i: usize| placement.components[i].center;
        for i in 0..PARTS {
            let (x, y) = spot(i);
            let (dx, dy) = (at(i).x_nm - at(0).x_nm, at(i).y_nm - at(0).y_nm);
            assert_eq!((dx, dy), (mm_to_nm(x), mm_to_nm(y)), "U{i} moved");
        }
        let outline = placement.board_outline;
        assert!(outline.max.x_nm - outline.min.x_nm > mm_to_nm(9.0 * STEP_MM));
        assert!(outline.max.y_nm - outline.min.y_nm > mm_to_nm(5.0 * STEP_MM));
    }
}
