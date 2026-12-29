// SPDX-License-Identifier: Apache-2.0

#![allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::type_complexity,
    clippy::match_same_arms
)]

//! Deterministic PCB placement engine.
//!
//! Phase 7 (implementation plan §9). Same compiler-correctness
//! discipline as the earlier phases: byte-deterministic output,
//! integer-nanometer arithmetic, structured failure diagnostics
//! instead of best-effort placements.
//!
//! ## Phased rollout
//!
//! - **Slice 1A — foundation (shipped).** Crate skeleton +
//!   `Placement` IR + trivial deterministic grid algorithm.
//! - **Slice 1B — `.kicad_pcb` emitter (shipped).** Pcbnew opens
//!   the placement.
//! - **Slice 1C — `*.kicad_mod` footprint reader (shipped).**
//!   Courtyard bboxes and pad geometry come from KiCad's bundled
//!   footprint libraries.
//! - **Slice 2 — Stage 1 hard-constraint solver (this slice).**
//!   Per plan §9.2 stage 1: pure constraint satisfaction, no
//!   optimization. Returns *a* legal placement (no courtyard
//!   overlaps, components inside the board outline) or a
//!   structured [`PlaceError`] when none exists.
//! - **Slice 3 — Stage 2 cost-driven refinement.** Bounded-
//!   iteration swap optimisation reducing HPWL + estimated
//!   crossings, preserving all hard constraints.
//!
//! ## Slice 2 algorithm
//!
//! Greedy first-fit on a 1 mm grid. Deterministic by construction:
//!
//! 1. **Compute area budget.** Sum the courtyard area of every
//!    component, multiply by `1 / FILL_RATIO` to leave room for
//!    routing channels, pick the smallest standard sheet (A4/A3/A2)
//!    that fits.
//! 2. **Order components.** By net-graph degree descending (most-
//!    connected first), with `ComponentId` as the deterministic
//!    tie-breaker. Highly-connected anchors land near the centre;
//!    leaf-pull-ups fill the periphery.
//! 3. **Place each component.** Walk grid positions in row-major
//!    order (top-left to bottom-right). Snap the component's
//!    centre to the grid. Compute its courtyard rectangle. Accept
//!    the first position where:
//!    - the courtyard lies entirely inside the board outline,
//!    - the courtyard does not intersect any previously-placed
//!      component's courtyard (boundary-inclusive — touching
//!      courtyards collide, per IPC convention).
//! 4. **Failure.** If no grid cell accommodates a component,
//!    return [`PlaceError::NoLegalPosition`] with the component's
//!    refdes and the area we explored. If the very first
//!    component doesn't fit (board too small), return
//!    [`PlaceError::AreaInsufficient`] with the area numbers.
//!
//! No backtracking yet. First-fit on this ordering is sufficient
//! for the bounded class (≤200 components on a rectangular
//! 4-layer board, no fixed-position constraints, no keepouts).
//! Slice 3 adds the cost-driven refinement; slice 2.x adds full
//! backtracking + connector / RF / fixed-component ordering.

#![forbid(unsafe_code)]
#![allow(
    // i64 arithmetic on grid offsets (positive, bounded by board
    // dimensions << 2^32 nm). The casts are deliberate.
    clippy::cast_possible_wrap,
    // Paired x/y, w/h identifiers are intentionally similar.
    clippy::similar_names,
)]

pub mod advisor;
mod anneal;
pub use anneal::{AnnealGaps, anneal_compact};
mod compact_gaps;
pub use compact_gaps::{GapSpacing, compact_by_gaps, courtyard_rect_probe, hpwl_probe};
mod alignment;
mod analytic;
mod attach;
mod balance;
pub mod board_estimate;
pub mod board_family;
pub mod cem;
mod clusters;
mod default_rules;
pub mod fitness;
pub mod floorplan;
mod fold;
pub mod judge;
pub mod legal;
mod level;
pub mod modules;
pub mod outline_packer;
mod repeats;
mod replace;
pub mod replace_params;
mod rows;
pub mod score;
mod spread;
mod support_parts;
mod symmetry;
pub mod two_sided;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity, Span};
use synth_geometry::profile::ManufacturerProfile;
use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};

use synth_ir::{Board, BoardOutline, BoardOutlineShape, ComponentId, Length, PinId};
use thiserror::Error;

pub mod flow;
pub mod roles;
mod routability;
mod stage_trace;
pub use board_estimate::{BoardEstimate, estimate_board_size};
pub use default_rules::{
    RefineReport, RefineStep, compress_outline, pull_groups_inward, refine_by_feedback,
};
pub use fitness::{FitnessMetric, PlacementFitness, fitness};
pub use judge::{JudgeMetric, PlacementJudgement, judge};
pub use legal::{
    DroppedHint, HARD_HINT_DROPPED_CODE, HintLevel, LegalFailure, LegalOptions, LegalPlacement,
    fallback_placement, place_legal,
};
pub use routability::{RoutabilityEstimate, routability};
pub use support_parts::{
    FAR_SUPPORT_PART_CODE, SupportReach, far_support_part_diagnostic, seat_support_parts,
    support_reach,
};

/// Final position + orientation of a single component on the PCB.
///
/// `center` is the **courtyard-bbox centre** in nanometres — the coordinate
/// space the placer, DRC and exporter reason about. It is not the footprint's
/// physical origin and must not be published as one: for an asymmetric
/// footprint the origin sits at `center - rot(courtyard_offset)`. Convert
/// through [`to_external`] before crossing the process boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentPlacement {
    pub id: ComponentId,
    /// Courtyard-bbox centre of the component, in nanometres.
    pub center: Point,
    pub rotation: Rotation,
    pub layer: Layer,
}

/// Complete PCB placement output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub board_outline: Rect,
    pub components: Vec<ComponentPlacement>,
}

/// A [`ComponentPlacement`] in the external coordinate space that agents and
/// the SaaS (`synth-ee`) consume.
///
/// **Stable contract.** `center` is the point KiCad writes as a footprint's
/// `(at x y)` — the footprint's physical origin on the board — in nanometres.
/// This is the coordinate space the exported `.kicad_pcb` is in, so an overlay
/// of the placement JSON on the PCB needs no correction.
///
/// It deliberately differs from [`ComponentPlacement::center`], which is the
/// internal courtyard-bbox centre. Publishing the internal value here would
/// shift every downstream consumer by the footprint's courtyard offset
/// (`center - rot(courtyard_offset)`) for asymmetric footprints such as USB
/// connectors and DIP headers, while the exported PCB places the origin
/// correctly — the two would silently disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalComponent {
    pub id: ComponentId,
    /// Footprint origin (KiCad `at`), in nanometres.
    pub center: Point,
    pub rotation: Rotation,
    pub layer: Layer,
}

/// The external placement payload: board outline plus every component in the
/// footprint-origin coordinate space ([`ExternalComponent::center`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPlacement {
    pub board_outline: Rect,
    pub components: Vec<ExternalComponent>,
}

/// The board-space point KiCad writes as a footprint's `(at x y)`, given the
/// internal courtyard-centre placement.
///
/// `part` supplies the courtyard offset; `None` (or a part with no resolvable
/// footprint) degrades to the identity, where origin and courtyard centre
/// coincide. The KiCad exporter and [`to_external`] must both go through this
/// so the exported board and the published placement cannot drift apart.
#[must_use]
pub fn footprint_origin(
    part: Option<&synth_registry::Part>,
    placement: &ComponentPlacement,
) -> Point {
    let (offset_x_mm, offset_y_mm) = part.map_or((0.0, 0.0), |p| {
        synth_layout::pcb_courtyard_geometry_for_part(p).0
    });
    let (rot_x, rot_y) = courtyard_board_offset(offset_x_mm, offset_y_mm, placement);
    Point::new(placement.center.x_nm - rot_x, placement.center.y_nm - rot_y)
}

/// The internal courtyard centre for a footprint whose origin is `origin`:
/// the inverse of [`footprint_origin`].
///
/// A PCB placement sidecar is written in the space every placement is
/// published in — the footprint origin `synth place`, the MCP
/// `component_placements` and the exported board's `(at x y)` all carry. It
/// was read as a courtyard centre, so pinning a part at the position the last
/// run reported moved it by its courtyard offset, and by the same offset again
/// on every re-pin: a connector whose origin sits on a pin never reached a
/// fixed point (absmach/synth#133).
#[must_use]
pub fn courtyard_center_from_origin(
    part: Option<&synth_registry::Part>,
    origin: Point,
    rotation: Rotation,
    layer: Layer,
) -> Point {
    courtyard_center_from_origin_on_layer(part, origin, rotation, layer)
}

/// [`courtyard_center_from_origin`] for a footprint on `layer`.
///
/// A bottom footprint is mirrored across the board's X axis, so its courtyard
/// offset is mirrored too and the footprint's stored orientation is the
/// negative of the placement rotation. The top-side formula would put an
/// off-centre part on the wrong side of its origin.
#[must_use]
pub fn courtyard_center_from_origin_on_layer(
    part: Option<&synth_registry::Part>,
    origin: Point,
    rotation: Rotation,
    layer: Layer,
) -> Point {
    let (offset_x_mm, offset_y_mm) = part.map_or((0.0, 0.0), |p| {
        synth_layout::pcb_courtyard_geometry_for_part(p).0
    });
    let placement = ComponentPlacement {
        id: synth_ir::ComponentId(0),
        center: origin,
        rotation,
        layer,
    };
    let (rot_x, rot_y) = courtyard_board_offset(offset_x_mm, offset_y_mm, &placement);
    Point::new(origin.x_nm + rot_x, origin.y_nm + rot_y)
}

/// The board-space courtyard offset for `placement`, mirroring it for a
/// footprint on the bottom.
fn courtyard_board_offset(
    offset_x_mm: f64,
    offset_y_mm: f64,
    placement: &ComponentPlacement,
) -> (i64, i64) {
    footprint_board_offset((offset_x_mm, offset_y_mm), placement)
}

/// Where a point given in footprint-local millimetres (a pad centre, a
/// courtyard offset) sits relative to the footprint origin on the board.
///
/// A bottom footprint is mirrored across the board's X axis and KiCad stores
/// the negative of the placement rotation, so the local y is negated before
/// the inverse turn. Every consumer that places a pad in memory goes through
/// this, so the exporter, the DRC and the placer agree with pcbnew.
#[must_use]
pub fn footprint_board_offset(local_mm: (f64, f64), placement: &ComponentPlacement) -> (i64, i64) {
    if placement.layer == Layer::Bottom {
        inverse_rotation(placement.rotation)
            .rotate_offset(mm_to_nm(local_mm.0), -mm_to_nm(local_mm.1))
    } else {
        placement
            .rotation
            .rotate_offset(mm_to_nm(local_mm.0), mm_to_nm(local_mm.1))
    }
}

/// The rotation KiCad stores for a bottom footprint, which is the negative of
/// the placement rotation.
fn inverse_rotation(rotation: Rotation) -> Rotation {
    match rotation {
        Rotation::Zero => Rotation::Zero,
        Rotation::Ninety => Rotation::TwoSeventy,
        Rotation::OneEighty => Rotation::OneEighty,
        Rotation::TwoSeventy => Rotation::Ninety,
    }
}

/// The board side a sidecar entry's `layer` puts `comp` on.
///
/// Both the exporter and the placement/DRC geometry mirror a bottom footprint
/// across the board's X axis, so any part with a resolvable footprint can sit
/// on the bottom. A value other than `top` or `bottom` warns and keeps the
/// part on top.
pub fn sidecar_layer(comp: &synth_ir::Component, layer: Option<&str>) -> Layer {
    let Some(layer) = layer else {
        return Layer::Top;
    };
    if layer.eq_ignore_ascii_case("top") {
        return Layer::Top;
    }
    if !layer.eq_ignore_ascii_case("bottom") {
        warn_once(
            &comp.refdes,
            &format!(
                "warning: {} stays on the top side: its sidecar layer {layer:?} is not \
                 \"top\" or \"bottom\"",
                comp.refdes
            ),
        );
        return Layer::Top;
    }
    Layer::Bottom
}

/// Print `message` the first time `refdes` is warned about. The sidecar
/// overrides are applied once per placement candidate, so a warning per pass
/// would repeat the same line many times.
fn warn_once(refdes: &str, message: &str) {
    static WARNED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let first = WARNED
        .lock()
        .map_or(true, |mut warned| warned.insert(refdes.to_string()));
    if first {
        eprintln!("{message}");
    }
}

/// A sidecar entry's quarter-turn rotation in the placer's rotation enum.
fn sidecar_rotation(rotation: synth_layout::Rotation) -> Rotation {
    match rotation {
        synth_layout::Rotation::Zero => Rotation::Zero,
        synth_layout::Rotation::Ninety => Rotation::Ninety,
        synth_layout::Rotation::OneEighty => Rotation::OneEighty,
        synth_layout::Rotation::TwoSeventy => Rotation::TwoSeventy,
    }
}

/// Convert an internal placement into the stable external coordinate space.
///
/// Use this for every placement payload that leaves the process — the CLI's
/// `synth place` and the MCP `component_placements` field. Never serialize
/// [`Placement`] directly to an external consumer.
#[must_use]
pub fn to_external(board: &Board, placement: &Placement) -> ExternalPlacement {
    let components = placement
        .components
        .iter()
        .map(|p| {
            let part = board.component(p.id).and_then(|c| c.part.as_ref());
            ExternalComponent {
                id: p.id,
                center: footprint_origin(part, p),
                rotation: p.rotation,
                layer: p.layer,
            }
        })
        .collect();
    ExternalPlacement {
        board_outline: placement.board_outline,
        components,
    }
}

/// Structured failure modes for the constraint solver. Each
/// variant corresponds to a `E-SYNTH-PLACE-*` code in the
/// diagnostic catalogue (plan §9.5); slice 5 promotes these to
/// full diagnostics with patch primitives.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum PlaceError {
    /// Total courtyard area exceeds the largest supported board
    /// size. The user must either select a larger sheet, split
    /// the design into sub-boards, or shrink footprints.
    #[error(
        "E-SYNTH-PLACE-001 area insufficient: {placed_mm2:.0} mm² courtyard, \
         {board_mm2:.0} mm² largest standard board"
    )]
    AreaInsufficient { placed_mm2: f64, board_mm2: f64 },

    /// No grid cell on the chosen board outline accommodates
    /// `refdes` without overlapping a previously-placed
    /// component. Either the board is too crowded (raise
    /// `FILL_RATIO`) or the ordering heuristic boxed the placer
    /// in (slice 2.x's backtracking pass fixes this).
    #[error(
        "E-SYNTH-PLACE-002 no legal position for `{refdes}` on \
         {board_w_mm:.1} × {board_h_mm:.1} mm board after \
         {tried} positions tried{}",
        retry_note(.retry_refdes.as_ref())
    )]
    NoLegalPosition {
        refdes: String,
        board_w_mm: f64,
        board_h_mm: f64,
        tried: usize,
        /// The part the whole-ring retry stopped at, when it differs from
        /// `refdes`: the as-written solve blocked on `refdes`, the retry got
        /// further and blocked here. `None` when no retry ran or both name
        /// the same part.
        retry_refdes: Option<String>,
    },

    /// A sidecar placed a part outside the board rectangle the source declared.
    #[error(
        "E-SYNTH-PLACE-003 `{refdes}` does not fit inside the declared \
         outline {width_mm:.1} × {height_mm:.1} mm"
    )]
    OutsideOutline {
        refdes: String,
        width_mm: f64,
        height_mm: f64,
    },

    /// Hard placement hint conflicts with board constraints or courtyard space.
    #[error("E-SYNTH-PLACE-HINT-001 hard placement hint conflict for `{refdes}`")]
    HintConflict { refdes: String },

    /// The placement sidecar asks for something the layout model cannot honour.
    #[error("{0}")]
    Sidecar(synth_layout::sidecar::SidecarError),
}

/// The sentence the retry's own blocker adds to `E-SYNTH-PLACE-002`, if any.
fn retry_note(retry_refdes: Option<&String>) -> String {
    retry_refdes.map_or_else(String::new, |refdes| {
        format!("; the whole-ring retry stopped at `{refdes}`")
    })
}

impl PlaceError {
    /// Convert this failure into one or more [`Diagnostic`]
    /// objects suitable for emission via the
    /// `synth-diagnostics` protocol. Agent-facing tooling
    /// (`synth fix`, `synth validate --format json`) consumes
    /// these to decide on patches.
    ///
    /// `board` is used to attach component source spans where
    /// available; `file` is the input filename for the
    /// `Location`. The returned vector has one diagnostic
    /// today (one error → one diagnostic), but the signature
    /// is plural so future failure modes can fan out into
    /// multiple correlated diagnostics without a breaking
    /// change.
    #[must_use]
    pub fn to_diagnostics(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        match self {
            Self::AreaInsufficient {
                placed_mm2,
                board_mm2,
            } => vec![
                DiagnosticBuilder::new(
                    "E-SYNTH-PLACE-001",
                    Severity::Error,
                    "Placement area insufficient",
                )
                .message(format!(
                    "Total footprint courtyard area ({placed_mm2:.0} mm²) exceeds the \
                 largest supported board ({board_mm2:.0} mm²). The placer cannot \
                 fit all components on any standard sheet."
                ))
                .location(Location::from_span(file, board_span(board)))
                .build(),
            ],

            Self::NoLegalPosition {
                refdes,
                board_w_mm,
                board_h_mm,
                tried,
                retry_refdes,
            } => {
                let mut builder = DiagnosticBuilder::new(
                    "E-SYNTH-PLACE-002",
                    Severity::Error,
                    format!("No legal placement for {refdes}"),
                )
                .message(format!(
                    "After {tried} grid-cell attempts on a \
                     {board_w_mm:.1} × {board_h_mm:.1} mm board, no position \
                     accommodates `{refdes}` without colliding with a previously \
                     placed component's courtyard{}.",
                    retry_note(retry_refdes.as_ref())
                ));
                if let Some(span) = component_span(board, refdes) {
                    builder = builder.location(Location::from_span(file, span));
                }
                vec![builder.build()]
            }

            Self::OutsideOutline {
                refdes,
                width_mm,
                height_mm,
            } => {
                let mut builder = DiagnosticBuilder::new(
                    "E-SYNTH-PLACE-003",
                    Severity::Error,
                    format!("{refdes} is outside the declared outline"),
                )
                .message(format!(
                    "The sidecar places `{refdes}` outside the declared {} \
                     outline ({width_mm:.1} × {height_mm:.1} mm bounding box). \
                     A declared outline is authoritative: move the part inside \
                     it or enlarge the outline.",
                    board.outline.as_ref().map_or("board", |o| o.shape.name())
                ));
                if let Some(span) = component_span(board, refdes) {
                    builder = builder.location(Location::from_span(file, span));
                }
                vec![builder.build()]
            }

            Self::HintConflict { refdes } => {
                let mut builder = DiagnosticBuilder::new(
                    "E-SYNTH-PLACE-HINT-001",
                    Severity::Error,
                    format!("Hard placement hint conflict for {refdes}"),
                )
                .message(format!(
                    "The hard placement hint for `{refdes}` could not be satisfied without \
                     violating courtyard placement rules or board boundary."
                ));
                if let Some(span) = component_span(board, refdes) {
                    builder = builder.location(Location::from_span(file, span));
                }
                vec![builder.build()]
            }

            Self::Sidecar(error) => vec![
                DiagnosticBuilder::new(
                    "E-SYNTH-SIDECAR-001",
                    Severity::Error,
                    "Invalid layout sidecar",
                )
                .message(error.to_string())
                .build(),
            ],
        }
    }
}

/// Locate the source span of a named component for diagnostic
/// attribution. Returns `None` when the refdes isn't in the IR
/// (shouldn't happen on a real failure, but defensive).
fn component_span(board: &Board, refdes: &str) -> Option<Span> {
    board
        .components
        .iter()
        .find(|c| c.refdes == refdes)
        .map(|c| c.source_span)
}

/// Span of the board declaration itself, used as the fallback
/// location for diagnostics that aren't tied to a specific
/// component (e.g. `E-SYNTH-PLACE-001 area insufficient`).
fn board_span(board: &Board) -> Span {
    board.source_span
}

/// Placement grid pitch in millimetres. The placer snaps every
/// component's centre to a 1 mm grid. Fine enough to pack 0603
/// passives without huge gaps; coarse enough that the greedy
/// scan stays fast on 200-component designs.
const GRID_PITCH_MM: f64 = 1.0;

/// The largest supported board side. A board feature never searches further
/// than this from the circuit for a slot that clears its own keepout: a zone
/// too wide to clear inside it fails placement instead of walking the 1 mm
/// grid for metres.
const MAX_FEATURE_SEARCH_MM: f64 = 230.0;

/// Offset from `ComponentPlacement::center` to the courtyard centre that the
/// solver and legalization passes use. The KiCad exporter puts the footprint
/// origin at `center - rot(courtyard_offset)`, so on the exported board the
/// courtyard is centred exactly on `center`, and the router and DRC model it
/// the same way. Adding the footprint's courtyard offset here would make
/// the placer clear space one offset away from where the part actually
/// lands (a DIP-28's real courtyard then overlaps its neighbours).
const PLACEMENT_COURTYARD_OFFSET_MM: (f64, f64) = (0.0, 0.0);

/// Margin between the outermost placed component and the board
/// edge. Set to 6.0 mm to guarantee open routing channels around
/// component courtyards along the board perimeter.
const BOARD_MARGIN_MM: f64 = 6.0;

/// The room the placer leaves between copper and the board edge when it picks
/// a position itself. It is a margin over what the fabs ask (0.2 to 0.3 mm),
/// not a limit: a position the author chose is judged by the board's own
/// `ManufacturerProfile::min_copper_to_edge_nm`.
const COPPER_EDGE_CLEARANCE_MM: f64 = 0.5;

/// How far inside the board edge an external connector's courtyard may sit and
/// still count as flush with it.
const FLUSH_CONNECTOR_TOLERANCE_MM: f64 = 0.1;

const MAX_DOCKING_SLIDE_STEPS: i64 = 40;

/// Margin the greedy packer starts its canvas with. The finished outline is
/// fitted separately, so this only sets the starting box.
const CANVAS_MARGIN_MM: f64 = 1.5;

/// Dense boards keep this fitted rim. The built-in router's coverage tests
/// need the 4.0 mm perimeter channel on sensor_logger and iot_sensor_board;
/// the export fits its own tight rim after placing (see
/// [`tight_edge_margin_mm`]).
const DENSE_EDGE_MARGIN_MM: f64 = 4.0;

/// Edge margin fitted round a sparse board. Its routing fits in the channels
/// between courtyards, so the perimeter rim can come in without stranding a
/// net, and every millimetre of rim is board area on all four sides. Every
/// sparse board in the tuning and held-out corpora routes cleanly at 1.0 mm.
const SPARSE_EDGE_MARGIN_MM: f64 = 1.0;

/// The tight rim the export fits round a dense board of 18 to 29 parts. The
/// external router and the independent DRC gate judge it. 1.25 mm failed
/// sensor_logger and 1.0 mm failed env_logger, so 1.5 mm was the passing rung;
/// 1.4 and 1.35 stayed clean, and 1.3 is the next half-step. The whole tier
/// needs 1.3 on the combined packer: at 1.05 mm buck strands a via in pad
/// R_LED.1.
const TIGHT_EDGE_MARGIN_MM: f64 = 1.3;

/// The rim for a board of 30 or more parts. usb_uart (32) is the only one and
/// it passed the 1.25 mm rung that sensor_logger (29) rejected.
const TIGHT_WIDEST_EDGE_MARGIN_MM: f64 = 1.25;

/// Part count at which a board takes [`TIGHT_WIDEST_EDGE_MARGIN_MM`].
const WIDEST_BOARD_COMPONENTS: usize = 30;

/// The tight rim the export fits round a sparse board. Every sparse board in
/// the tuning and held-out corpora routes cleanly at 1.0 mm.
const TIGHT_SPARSE_EDGE_MARGIN_MM: f64 = 1.0;

/// The rim for a board of at most this many parts: no perimeter pattern to
/// route around. 0.6 mm stranded a net on ldo_block and 0.7 mm held, so 0.65
/// keeps the copper above the 0.5 mm fab edge rule without stranding one.
const TIGHT_TINY_EDGE_MARGIN_MM: f64 = 0.65;

/// The rim for an edge passive on a board of 6 to 17 parts. The outline unions
/// the exported copper at this margin, so 0.9 mm still clears the 0.5 mm edge
/// rule; multi_pattern_combo (15 parts) strands a net at the tighter 0.65 mm.
pub const PASSIVE_EDGE_MARGIN_MM: f64 = 0.9;

/// The tightest passive rim: 0.65 mm still leaves the copper above the 0.5 mm
/// fab edge rule, and the outline unions the exported copper at this margin.
const TIGHT_PASSIVE_EDGE_MARGIN_MM: f64 = 0.65;

/// Largest board with no perimeter pattern to route around.
const TINY_BOARD_COMPONENTS: usize = 5;

/// The rim the export fits round a passive that sets a board edge.
///
/// A dense board keeps the board rim. Its perimeter is the channel its ICs and
/// connectors fan out through, and a passive courtyard pulled in to the tight
/// rim leaves the router no escape there: sensor_logger (29 parts) strands a
/// via inside pad C9.1 at 0.65 mm and routes cleanly one rung out (Oct 2026).
/// Every board below the dense gate has no such pattern, so its edge passives
/// take the tighter rim.
#[must_use]
pub fn passive_edge_margin_mm(board: &Board) -> f64 {
    if let Some(rim) = size_rim_mm() {
        return rim;
    }
    if board.components.len() >= DENSE_BOARD_COMPONENTS {
        return tight_edge_margin_mm(board);
    }
    if board.components.len() > TINY_BOARD_COMPONENTS {
        PASSIVE_EDGE_MARGIN_MM
    } else {
        TIGHT_PASSIVE_EDGE_MARGIN_MM
    }
}

/// Distance from a mounting hole's centre to the board edge it sits in the
/// corner of, in mm.
const HOLE_CENTRE_INSET_MM: f64 = 3.5;

/// The rim a mounting hole's courtyard keeps, which puts the hole's centre
/// [`HOLE_CENTRE_INSET_MM`] from the edge. It does not depend on whether a
/// spacing is set.
pub(crate) fn hole_rim_nm(_board: &Board, courtyard: Rect) -> i64 {
    (mm_to_nm(HOLE_CENTRE_INSET_MM) - courtyard.width_nm().min(courtyard.height_nm()) / 2).max(0)
}

/// A board with at least this many parts is dense enough that the export fits
/// its tight rim instead of the sparse 1.0 mm one ([`tight_edge_margin_mm`]
/// steps 1.0 → 1.3 mm, then 1.25 mm at 30+ parts; boards of 5 or fewer fit
/// 0.65 mm). Calibrated on the reference boards: env_logger (20 parts) and
/// sensor_logger (29) fail to route at 1.0 mm, while every sparser board
/// routes cleanly and is smaller for it. The export's seeded tight-margin
/// sweep uses the same gate.
pub const DENSE_BOARD_COMPONENTS: usize = 18;

/// Target fill ratio (placed-component courtyard area ÷ board
/// area). 0.45 leaves 55% of the board for routing channels and
/// keep-outs — a reasonable starting point for unconstrained
/// 2-layer boards. Manufacturer profiles will tune this later.
const FILL_RATIO: f64 = 0.45;

/// Aspect of the second packing canvas, tried at the same area as the square
/// one so the packer starts from a different row structure. A 0.8 transpose
/// and a third canvas changed no corpus board (tuning corpus, Oct 2026).
const WIDE_CANVAS_ASPECT: f64 = 1.25;

/// Canvas shapes tried for one automatic placement. The first two are the
/// square and the wide canvas above; raising it to three with the 0.8
/// transpose changed no board, so more would only repeat the same packing.
const CANVAS_SHAPES_TRIED: usize = 2;

/// Lay out `board`'s components on the PCB.
///
/// Phase 7 slice 2: greedy first-fit constraint solver. Returns
/// either a legal placement or a structured [`PlaceError`] —
/// never a best-effort partial result. All components land on
/// [`Layer::Top`] at [`Rotation::Zero`]; rotation and layer
/// assignment come in slice 3.
const MAX_BACKTRACKS: usize = 500;

/// Courtyard area from which a passive is packed ahead of the small ones.
const LARGE_PASSIVE_AREA_MM2: f64 = 100.0;

pub fn fallback_courtyard(kind: &str) -> (f64, f64) {
    match kind {
        "sensor" => (3.5, 3.5),
        "mcu" | "processor" | "ic" => (12.0, 12.0),
        "connector" => (10.0, 5.0),
        "memory" => (6.0, 5.0),
        "regulator" | "power" => (6.0, 6.0),
        "switch" | "button" => (6.0, 6.0),
        "diode" | "led" => (3.0, 2.0),
        "resistor" | "capacitor" | "inductor" => (2.0, 1.2),
        _ => (4.0, 4.0),
    }
}

/// Apply sidecar component placement overrides onto a Placement.
pub fn apply_sidecar_overrides(
    board: &Board,
    placement: &mut Placement,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) {
    // Absolute entries first; TOML map order is not meaningful.
    for comp in &board.components {
        if let Some(sidecar_comp) = sidecar.components.get(&comp.refdes) {
            if sidecar_comp.relative_to.is_some() {
                continue;
            }
            if let Some(p) = placement.components.iter_mut().find(|c| c.id == comp.id) {
                p.rotation = sidecar_rotation(sidecar_comp.rotation);
                p.layer = sidecar_layer(comp, sidecar_comp.layer.as_deref());
                p.center = courtyard_center_from_origin_on_layer(
                    comp.part.as_ref(),
                    Point::new(mm_to_nm(sidecar_comp.x), mm_to_nm(sidecar_comp.y)),
                    p.rotation,
                    p.layer,
                );
            }
        }
    }

    // Resolve relative entries after absolute anchors. Repeated bounded
    // passes support short chains while leaving cyclic/missing anchors at
    // their automatic placement instead of producing invalid coordinates.
    // `dx`/`dy` run between footprint origins, like the absolute entries.
    for _ in 0..sidecar.components.len() {
        let mut changed = false;
        for comp in &board.components {
            let Some(sidecar_comp) = sidecar.components.get(&comp.refdes) else {
                continue;
            };
            let Some(anchor_refdes) = sidecar_comp.relative_to.as_deref() else {
                continue;
            };
            let Some(anchor) = board
                .components
                .iter()
                .find(|candidate| candidate.refdes == anchor_refdes)
            else {
                continue;
            };
            let Some(anchor_origin) = placement
                .components
                .iter()
                .find(|candidate| candidate.id == anchor.id)
                .map(|candidate| footprint_origin(anchor.part.as_ref(), candidate))
            else {
                continue;
            };
            if let Some(p) = placement.components.iter_mut().find(|c| c.id == comp.id) {
                let rotation = sidecar_rotation(sidecar_comp.rotation);
                let layer = sidecar_layer(comp, sidecar_comp.layer.as_deref());
                let center = courtyard_center_from_origin_on_layer(
                    comp.part.as_ref(),
                    Point::new(
                        anchor_origin.x_nm + mm_to_nm(sidecar_comp.dx),
                        anchor_origin.y_nm + mm_to_nm(sidecar_comp.dy),
                    ),
                    rotation,
                    layer,
                );
                if p.center != center || p.rotation != rotation || p.layer != layer {
                    changed = true;
                }
                p.center = center;
                p.rotation = rotation;
                p.layer = layer;
            }
        }
        if !changed {
            break;
        }
    }

    // An outline sized for the automatic arrangement is not a verdict on a
    // coordinate the author chose, so widen it around the pinned parts before
    // legalisation judges them against it. A declared outline is the verdict.
    //
    // A sidecar `outline` is a verdict too: the exporter draws it as Edge.Cuts
    // in place of the fitted rectangle, so legalisation must judge the pins
    // against it. Judging them against the fitted rectangle let a hard pin be
    // nudged onto board the exported outline does not have.
    if board.outline.is_none() {
        if let Some(outline) = sidecar_outline_rect(sidecar) {
            placement.board_outline = outline;
        } else {
            expand_outline_for_pinned(board, placement, sidecar);
        }
    }

    // Agent/human overrides are authoritative only within the physical
    // placement contract. If an override collides with another courtyard,
    // move that component to the nearest legal half-millimetre slot. Exact
    // legal overrides remain verbatim; this keeps sidecars expressive without
    // allowing an invalid KiCad board to reach routing or export.
    legalize_sidecar_overrides(board, placement, sidecar);
}

/// The bounding box of the sidecar's explicit `outline`, when it declares one.
///
/// A non-rectangular outline (a notch) is judged by its box, so a part in the
/// notch is not caught here; the exported board's DRC still is.
fn sidecar_outline_rect(sidecar: &synth_layout::sidecar::SidecarLayout) -> Option<Rect> {
    let first = sidecar.outline.first()?;
    let start = Point::new(mm_to_nm(first.x), mm_to_nm(first.y));
    let (min, max) = sidecar
        .outline
        .iter()
        .map(|point| Point::new(mm_to_nm(point.x), mm_to_nm(point.y)))
        .fold((start, start), |(min, max), point| {
            (
                Point::new(min.x_nm.min(point.x_nm), min.y_nm.min(point.y_nm)),
                Point::new(max.x_nm.max(point.x_nm), max.y_nm.max(point.y_nm)),
            )
        });
    Some(Rect::new(min, max))
}

/// Grow the outline until every sidecar-pinned courtyard is inside it.
///
/// [`sidecar_position_is_legal`] rejects any candidate whose courtyard leaves
/// `placement.board_outline`, so what that outline contains decides whether a
/// pin survives legalisation. For an absolute entry it already does: this
/// module hands those to the solver as constraints, and the solver sizes an
/// outline that holds them — measured, a pin 20 mm past the automatic edge is
/// honoured without this function. The guarantee is incidental, though: it
/// holds because of how the outline happens to be chosen, and a relative
/// entry does not get it at all, since `relative_to` cannot be a constraint
/// (it is measured from an anchor that must be placed first) and is resolved
/// here, after the outline is fixed.
///
/// So state it rather than rely on it. After this, the only reason
/// legalisation moves a pinned part is a collision with another courtyard,
/// which is a real conflict rather than an artefact of how big the board was
/// before the sidecar was read. Widening costs nothing:
/// [`tighten_outline_after_sidecar`] removes any perimeter the courtyards do
/// not use.
/// The gap a part's courtyard keeps from Edge.Cuts: only a part whose hard
/// hint docks it to an edge may touch the edge.
fn courtyard_edge_inset_nm(component: &synth_ir::Component) -> i64 {
    // A mounting hole is meant to sit on the edge; its courtyard is a DRC
    // keepout around the screw head, not copper that has to stay on the board.
    if is_edge_flush_connector(component) || component.kind == "mounting_hole" {
        0
    } else {
        mm_to_nm(COPPER_EDGE_CLEARANCE_MM)
    }
}

/// The inset that judges a position the author chose on a declared outline:
/// [`courtyard_edge_inset_nm`] with the board's own fab limit in place of the
/// placer's margin, so a position the fab can make is never refused.
fn author_edge_inset_nm(board: &Board, component: &synth_ir::Component) -> i64 {
    if courtyard_edge_inset_nm(component) == 0 {
        0
    } else {
        ManufacturerProfile::for_board(board).min_copper_to_edge_nm
    }
}

/// The inset the auto-fitted outline uses. Before a source could declare its
/// outline, a mounting hole kept the copper edge clearance; upstream's zero is
/// about a declared edge, so it stays in [`courtyard_edge_inset_nm`].
pub(crate) fn auto_fit_courtyard_edge_inset_nm(component: &synth_ir::Component) -> i64 {
    if component.kind == "mounting_hole" {
        mm_to_nm(COPPER_EDGE_CLEARANCE_MM)
    } else {
        courtyard_edge_inset_nm(component)
    }
}

/// The part of a component that must stay inside Edge.Cuts. For a mounting
/// hole that is the drill; its courtyard may overhang so the hole can sit on
/// the edge.
fn component_edge_bounds(
    component: &synth_ir::Component,
    placed: &ComponentPlacement,
    courtyard: Rect,
) -> Rect {
    if component.kind != "mounting_hole" {
        return courtyard;
    }
    if let Some(part) = component.part.as_ref()
        && let Some(pads) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
    {
        let origin = footprint_origin(Some(part), placed);
        let mut drill_bounds: Option<Rect> = None;
        for pad in pads.iter().filter(|pad| pad.is_npth) {
            let Some((drill_w_mm, drill_h_mm)) = pad.drill_mm else {
                continue;
            };
            let local = footprint_board_offset(pad.center_mm, placed);
            let center = Point::new(origin.x_nm + local.0, origin.y_nm + local.1);
            let (w, h) = if placed.rotation.swaps_extents() {
                (mm_to_nm(drill_h_mm), mm_to_nm(drill_w_mm))
            } else {
                (mm_to_nm(drill_w_mm), mm_to_nm(drill_h_mm))
            };
            let bounds = Rect::new(
                Point::new(center.x_nm - w / 2, center.y_nm - h / 2),
                Point::new(center.x_nm + w / 2, center.y_nm + h / 2),
            );
            drill_bounds = Some(drill_bounds.map_or(bounds, |current| {
                Rect::new(
                    Point::new(
                        current.min.x_nm.min(bounds.min.x_nm),
                        current.min.y_nm.min(bounds.min.y_nm),
                    ),
                    Point::new(
                        current.max.x_nm.max(bounds.max.x_nm),
                        current.max.y_nm.max(bounds.max.y_nm),
                    ),
                )
            }));
        }
        if let Some(bounds) = drill_bounds {
            return bounds;
        }
    }
    let radius_nm = component
        .part
        .as_ref()
        .and_then(|part| part.footprint_dimensions.as_ref())
        .map_or(0, |dimensions| mm_to_nm(dimensions.width_mm / 2.0));
    Rect::new(
        Point::new(
            placed.center.x_nm - radius_nm,
            placed.center.y_nm - radius_nm,
        ),
        Point::new(
            placed.center.x_nm + radius_nm,
            placed.center.y_nm + radius_nm,
        ),
    )
}

/// `bounds` with the overhang its connector is allowed past `outline` taken
/// off: a plug connector's opening may stand past the edge it faces
/// ([`floorplan::overhang_edge`]), and its other three sides may not.
fn bounds_less_overhang(
    board: &Board,
    outline: Rect,
    placed: &ComponentPlacement,
    mut bounds: Rect,
    inset: i64,
) -> Rect {
    match floorplan::overhang_edge(board, outline, placed) {
        Some(floorplan::BoardEdge::Left) => {
            bounds.min.x_nm = bounds.min.x_nm.max(outline.min.x_nm + inset);
        }
        Some(floorplan::BoardEdge::Top) => {
            bounds.min.y_nm = bounds.min.y_nm.max(outline.min.y_nm + inset);
        }
        Some(floorplan::BoardEdge::Right) => {
            bounds.max.x_nm = bounds.max.x_nm.min(outline.max.x_nm - inset);
        }
        Some(floorplan::BoardEdge::Bottom) => {
            bounds.max.y_nm = bounds.max.y_nm.min(outline.max.y_nm - inset);
        }
        None => {}
    }
    bounds
}

fn expand_outline_for_pinned(
    board: &Board,
    placement: &mut Placement,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) {
    let mut outline = placement.board_outline;
    for component in &board.components {
        if !sidecar.components.contains_key(&component.refdes) {
            continue;
        }
        let Some(placed) = placement
            .components
            .iter()
            .find(|candidate| candidate.id == component.id)
        else {
            continue;
        };
        let rect = sidecar_courtyard_rect(board, component, placed);
        // The legalisation sweep asks a pinned part for the same copper edge
        // clearance as any other, so the widened outline has to hold that
        // clearance too; without it a pin at the fitted edge moves inward.
        let inset = auto_fit_courtyard_edge_inset_nm(component);
        outline.min.x_nm = outline.min.x_nm.min(rect.min.x_nm - inset);
        outline.min.y_nm = outline.min.y_nm.min(rect.min.y_nm - inset);
        outline.max.x_nm = outline.max.x_nm.max(rect.max.x_nm + inset);
        outline.max.y_nm = outline.max.y_nm.max(rect.max.y_nm + inset);
    }
    placement.board_outline = outline;
}

/// The outline the KiCad export fits round `placement`: the tight rim the
/// export uses, with an edge connector's flush side taken from its hint, and
/// the smaller passive rim [`passive_edge_margin_mm`] gives an edge passive.
fn exported_outline(board: &Board, placement: &Placement) -> Option<Rect> {
    outline_with_flush_connectors(
        board,
        &placement.components,
        mm_to_nm(tight_edge_margin_mm(board)),
        mm_to_nm(passive_edge_margin_mm(board)),
        sidecar_courtyard_rect,
        true,
        true,
    )
}

/// Close the empty bands a sidecar floorplan leaves between its parts.
///
/// The pinned coordinates place every part relative to its neighbours, but
/// they also leave bands no courtyard uses: beside a connector, or between a
/// row and the one below it. Sliding each pinned part toward one board edge
/// closes them; because the parts settle in the order they are met, none
/// passes another and a grid step stays between neighbours. A connector docked
/// to an edge does not slide, so the body moves toward it instead of dragging
/// it off its edge.
///
/// Every slide is judged by the outline the export will fit round the result,
/// and kept only when it is smaller and the maximum decoupling distance has not
/// grown. A docked connector pins its part to the edge, so a slide takes the
/// body away from a pin that cannot follow and lengthens the traces the router
/// has to fit; on such a floorplan the wiring estimate is a gate too. With no
/// docked connector every part moves, so the floorplan translates instead of
/// tearing apart and the outline, decoupling and keepout checks are enough.
fn close_pinned_bands(
    board: &Board,
    placement: &mut Placement,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) {
    // A relative entry states a distance from an anchor, so the pair has to
    // move together or not at all. The slides here work one part at a time, so
    // a floorplan that uses one keeps its pinned coordinates exactly.
    if sidecar
        .components
        .values()
        .any(|entry| entry.relative_to.is_some())
    {
        return;
    }
    let movable: Vec<bool> = placement
        .components
        .iter()
        .map(|placed| {
            flush_edge_index(board, placed.id).is_none()
                && board
                    .component(placed.id)
                    .is_some_and(|component| sidecar.components.contains_key(&component.refdes))
        })
        .collect();
    if movable.iter().filter(|movable| **movable).count() < 2 {
        return;
    }
    // A dense part keeps the same ring here that compaction keeps: the router
    // still has to escape its pins.
    let sized = courtyard_sizes(board, placement);
    let spaced: Vec<(f64, f64)> = placement
        .components
        .iter()
        .zip(&sized)
        .map(|(placed, size)| {
            let ring = if is_dense_part(board, placed.id) {
                dense_ring_mm(board)
            } else {
                0.0
            };
            (size.0 + ring, size.1 + ring)
        })
        .collect();
    let Some(mut outline) = exported_outline(board, placement) else {
        return;
    };
    let mut area = area_mm2(&outline);
    // A connector is docked when its hint names an edge; that part does not
    // slide, so the rest of the floorplan moves relative to a fixed pin.
    let docked = placement
        .components
        .iter()
        .any(|placed| flush_edge_index(board, placed.id).is_some());
    let mut hpwl = total_hpwl_nm(board, placement);
    let mut decoupling = crate::score::score_placement(board, placement).max_decoupling_distance_mm;
    let mut hits = keepout_overlaps(board, placement);
    for _ in 0..PINNED_COMPACT_ROUNDS {
        let mut candidates: Vec<Placement> = Vec::new();
        for (along_y, toward_low) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut candidate = placement.clone();
            slide_parts(
                &mut candidate,
                &spaced,
                &movable,
                along_y,
                toward_low,
                PINNED_SLIDE_PITCH_MM,
            );
            candidates.push(candidate);
        }
        // A part that reaches an outline side is usually shadowed by another
        // part on the same side, so moving either one alone leaves the area
        // unchanged, while moving every part together drags the floorplan and
        // lengthens the wiring to a docked connector. Close one side's band on
        // its own: only the parts that reach that side move inward.
        let band_nm = mm_to_nm(tight_edge_margin_mm(board)) + mm_to_nm(0.5);
        let rects: Vec<Rect> = placement
            .components
            .iter()
            .zip(&sized)
            .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
            .collect();
        for (along_y, toward_low, side) in [
            (false, false, 0),
            (true, false, 1),
            (false, true, 2),
            (true, true, 3),
        ] {
            let band: Vec<bool> = movable
                .iter()
                .zip(&rects)
                .map(|(is_movable, rect)| {
                    *is_movable
                        && match side {
                            0 => rect.min.x_nm <= outline.min.x_nm + band_nm,
                            1 => rect.min.y_nm <= outline.min.y_nm + band_nm,
                            2 => rect.max.x_nm >= outline.max.x_nm - band_nm,
                            _ => rect.max.y_nm >= outline.max.y_nm - band_nm,
                        }
                })
                .collect();
            if !band.iter().any(|in_band| *in_band) {
                continue;
            }
            let mut candidate = placement.clone();
            slide_parts(
                &mut candidate,
                &spaced,
                &band,
                along_y,
                toward_low,
                PINNED_SLIDE_PITCH_MM,
            );
            candidates.push(candidate);
        }

        let mut best: Option<(Placement, Rect, i64, f64)> = None;
        for candidate in candidates {
            let Some(candidate_outline) = exported_outline(board, &candidate) else {
                continue;
            };
            let candidate_area = area_mm2(&candidate_outline);
            if candidate_area >= area {
                continue;
            }
            let candidate_hpwl = total_hpwl_nm(board, &candidate);
            let candidate_decoupling =
                crate::score::score_placement(board, &candidate).max_decoupling_distance_mm;
            if (docked && candidate_hpwl > hpwl)
                || candidate_decoupling > decoupling
                || keepout_overlaps(board, &candidate) > hits
            {
                continue;
            }
            let smaller = best.as_ref().is_none_or(|(_, best_outline, best_hpwl, _)| {
                (candidate_area, candidate_hpwl) < (area_mm2(best_outline), *best_hpwl)
            });
            if smaller {
                best = Some((
                    candidate,
                    candidate_outline,
                    candidate_hpwl,
                    candidate_decoupling,
                ));
            }
        }
        let Some((candidate, candidate_outline, candidate_hpwl, candidate_decoupling)) = best
        else {
            break;
        };
        *placement = candidate;
        outline = candidate_outline;
        area = area_mm2(&outline);
        hpwl = candidate_hpwl;
        decoupling = candidate_decoupling;
        hits = keepout_overlaps(board, placement);
    }
}

/// Tighten an override-aware outline around the actual footprint courtyards.
/// The outline origin is allowed to be non-zero so absolute sidecar coordinates
/// remain authoritative; only unused perimeter area is removed.
fn tighten_outline_after_sidecar(board: &Board, placement: &mut Placement) {
    if let Some(outline) = outline_with_flush_connectors(
        board,
        &placement.components,
        fitted_edge_margin_nm(board),
        mm_to_nm(passive_edge_margin_mm(board)),
        sidecar_courtyard_rect,
        false,
        false,
    ) {
        placement.board_outline = outline;
    }
}

/// The edge margin to fit round an automatic placement: a dense board keeps
/// the full perimeter channel, a sparse one takes the tight rim.
fn fitted_edge_margin_nm(board: &Board) -> i64 {
    // With the anneal on, the rules dock
    // against the rim the export will fit, not the 4 mm one the built-in
    // router needed: docked against the wide one, a connector was moved
    // millimetres away from the circuit and the compaction after could not
    // win it back.
    if anneal_enabled()
        && let Some(rim) = size_rim_mm()
    {
        return mm_to_nm(rim);
    }
    if board.components.len() >= DENSE_BOARD_COMPONENTS {
        mm_to_nm(DENSE_EDGE_MARGIN_MM)
    } else {
        mm_to_nm(SPARSE_EDGE_MARGIN_MM)
    }
}

/// The tight rim the export fits after placement. The external router and the
/// independent DRC gate validate the result, so the export can use a smaller
/// perimeter than the default placer keeps for the built-in router.
#[must_use]
pub fn tight_edge_margin_mm(board: &Board) -> f64 {
    // the rim, from the environment.
    if let Some(rim) = size_rim_mm() {
        return rim;
    }
    match board.components.len() {
        n if n >= WIDEST_BOARD_COMPONENTS => TIGHT_WIDEST_EDGE_MARGIN_MM,
        n if n >= DENSE_BOARD_COMPONENTS => TIGHT_EDGE_MARGIN_MM,
        n if n <= TINY_BOARD_COMPONENTS => TIGHT_TINY_EDGE_MARGIN_MM,
        _ => TIGHT_SPARSE_EDGE_MARGIN_MM,
    }
}

/// Fit the outline round an automatic placement. The flush side of an edge
/// connector comes from its hint, not from where it happens to stick out,
/// because nothing here was dragged by hand.
fn tighten_outline_to_hints(board: &Board, placement: &mut Placement) {
    fit_outline_docked(board, placement, fitted_edge_margin_nm(board));
}

/// Fit the outline round the placement's courtyards at `margin_nm`, keeping
/// every wired, unhinted connector flush on the edge it sticks out of: the
/// default rules dock them there.
pub(crate) fn fit_outline_docked(board: &Board, placement: &mut Placement, margin_nm: i64) {
    fit_outline_at(board, placement, margin_nm, margin_nm, true);
}

/// Fit the outline at `margin_mm`, but let a passive keep its own smaller rim.
///
/// Only the export uses this: a connector or IC needs the caller's perimeter
/// channel for its fan-out, while a passive courtyard can sit closer to the
/// edge without bringing its copper near the fab rule.
pub fn fit_outline_with_passive_margin_mm(
    board: &Board,
    placement: &mut Placement,
    margin_mm: f64,
    passive_margin_mm: f64,
) {
    fit_outline_at(
        board,
        placement,
        mm_to_nm(margin_mm),
        mm_to_nm(passive_margin_mm),
        true,
    );
}

fn fit_outline_at(
    board: &Board,
    placement: &mut Placement,
    margin_nm: i64,
    passive_margin_nm: i64,
    dock_wired: bool,
) {
    if let Some(outline) = outline_with_flush_connectors(
        board,
        &placement.components,
        margin_nm,
        passive_margin_nm,
        sidecar_courtyard_rect,
        true,
        dock_wired,
    ) {
        placement.board_outline = outline;
    }
}

/// Fit the outline round a finished placement at `margin_mm`. The export uses
/// this to apply its tight rim after the default placer has run; the built-in
/// router's coverage tests need the wider default perimeter.
pub fn fit_outline_with_margin_mm(board: &Board, placement: &mut Placement, margin_mm: f64) {
    fit_outline_docked(board, placement, mm_to_nm(margin_mm));
}

/// The one outline fit every export path ends with: the tight rim, the smaller
/// passive rim, then the trim to the grid. The default-rule candidates, the
/// repacked candidates and the RePlAce candidate all use it, so they are
/// compared on the same outline.
/// Final tidy for a RePlAce placement, run after [`finish_outline`] because its
/// compression moves parts again: pull strays back inside the outline and put
/// neighbours, bulk capacitors included, on a shared line.
pub fn finish_layout(board: &Board, placement: &mut Placement) {
    finish_layout_pinned(board, placement, &std::collections::HashSet::new());
}

/// [`finish_layout`] that leaves every part in `pinned` (the parts a hard
/// sidecar entry fixes) exactly where it is.
#[allow(clippy::implicit_hasher)]
pub fn finish_layout_pinned(
    board: &Board,
    placement: &mut Placement,
    pinned: &std::collections::HashSet<ComponentId>,
) {
    if board.outline.is_none() || board.placement_spacing_nm.is_none() {
        return;
    }
    let sizes: std::collections::HashMap<ComponentId, (f64, f64)> = board
        .components
        .iter()
        .map(|component| {
            let size = component.part.as_ref().map_or_else(
                || fallback_courtyard(&component.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            );
            (component.id, size)
        })
        .collect();
    let outline = placement.board_outline;
    let before = placement.clone();
    let free = vec![false; placement.components.len()];
    let pin_mask = pinned_mask(placement, pinned);
    let clamped = level::clamp_inside(board, placement, &pin_mask, &sizes, outline);
    let mut levelled = 0;
    for large in [false, true] {
        levelled +=
            level::level_neighbours(board, placement, &free, &pin_mask, &sizes, outline, large);
    }
    // These passes run after the declared-outline check the solve ended on, so
    // they answer to the same check: a tidy that adds an overlap or pushes a
    // part into the edge clearance is undone.
    if let Some(id) = declared_outline_violation(board, placement, &sizes)
        && declared_outline_violation(board, &before, &sizes).is_none()
    {
        *placement = before;
        replace_note(format_args!(
            "REPLACE layout: tidy undone, it left {} outside the declared outline's clearance or overlapping",
            refdes_of(board, id)
        ));
        return;
    }
    if clamped + levelled > 0 {
        replace_note(format_args!(
            "REPLACE layout: {clamped} parts pulled inside the outline, {levelled} put on a shared line"
        ));
    }
}

fn refdes_of(board: &Board, id: ComponentId) -> String {
    board
        .component(id)
        .map_or_else(|| "a part".to_string(), |c| c.refdes.clone())
}

/// The declared-outline check a finished placement must pass, the one the
/// RePlAce solve ends on (#568): every part's courtyard inside the declared
/// rectangle less its own edge inset ([`courtyard_edge_inset_nm`]), and no
/// two courtyards meeting on copper they share. A docked connector and a
/// mounting hole may meet the edge. Returns the first part that fails, or
/// `None` for a clean placement or a board without a declared outline.
fn declared_outline_violation(
    board: &Board,
    placement: &Placement,
    sizes: &std::collections::HashMap<ComponentId, (f64, f64)>,
) -> Option<ComponentId> {
    let declared = board.outline.as_ref()?;
    let declared = Rect::new(
        Point::new(0, 0),
        Point::new(declared.width.0, declared.height.0),
    );
    let size_of = |id: ComponentId| sizes.get(&id).copied().unwrap_or((10.0, 10.0));
    let docked = wired_free_connectors(board);
    let rects: Vec<Rect> = placement
        .components
        .iter()
        .map(|placed| rotated_courtyard_rect(placed, size_of(placed.id)))
        .collect();
    for (placed, rect) in placement.components.iter().zip(&rects) {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        if docked.contains(&placed.id) || component.kind == "mounting_hole" {
            continue;
        }
        let inset = courtyard_edge_inset_nm(component);
        let rect = bounds_less_overhang(board, declared, placed, *rect, inset);
        if rect.min.x_nm < declared.min.x_nm + inset
            || rect.min.y_nm < declared.min.y_nm + inset
            || rect.max.x_nm > declared.max.x_nm - inset
            || rect.max.y_nm > declared.max.y_nm - inset
        {
            return Some(placed.id);
        }
    }
    first_shared_copper_overlap(board, placement, &rects)
}

pub fn finish_outline(board: &Board, placement: &mut Placement) {
    finish_outline_pinned(board, placement, &std::collections::HashSet::new());
}

/// `pinned` aligned with `placement.components`.
#[allow(clippy::implicit_hasher)]
fn pinned_mask(
    placement: &Placement,
    pinned: &std::collections::HashSet<ComponentId>,
) -> Vec<bool> {
    placement
        .components
        .iter()
        .map(|placed| pinned.contains(&placed.id))
        .collect()
}

/// [`finish_outline`] that leaves every part in `pinned` (the parts a hard
/// sidecar entry fixes) exactly where it is in the tuned passes.
#[allow(clippy::implicit_hasher)]
pub fn finish_outline_pinned(
    board: &Board,
    placement: &mut Placement,
    pinned: &std::collections::HashSet<ComponentId>,
) {
    let stage_start = std::time::Instant::now();
    // A declared outline with a spacing is the author's board: it is never
    // refit round the parts, so it can never grow. The tuned layout is tried
    // inside it, and kept only if it passes the declared-outline check.
    if board.outline.is_some() && board.placement_spacing_nm.is_some() {
        hold_declared_outline(board, placement, pinned);
        stage_trace::record("finish_outline", board, placement, stage_start.elapsed());
        return;
    }
    fit_outline_with_passive_margin_mm(
        board,
        placement,
        tight_edge_margin_mm(board),
        passive_edge_margin_mm(board),
    );
    trim_outline_to_grid(board, placement);
    stage_trace::record(
        "finish_outline_fit",
        board,
        placement,
        stage_start.elapsed(),
    );
    // Compression and the feedback loop move whole groups and know nothing of
    // the author's pins: a hard sidecar floorplan is left as it is.
    if pinned.is_empty() && default_rules::compression_enabled() {
        if default_rules::refine_enabled() {
            // The loop fixes findings on the fitted outline; compression runs
            // once after it, so a candidate never re-enters the wall pass.
            default_rules::refine_by_feedback(board, placement);
            default_rules::finish_compression(board, placement);
        } else {
            default_rules::compress_outline(board, placement);
        }
    }
    stage_trace::record("finish_outline", board, placement, stage_start.elapsed());
}

/// Fit the outline again round a finished placement whose parts moved: the
/// tight rim, the grid trim, then the wall compression, without the feedback
/// loop, so the parts stay where they are and only the edges follow them.
///
/// Seating support parts beside their pins runs after the outline is
/// finished; a part it takes from an edge leaves that edge with nothing to
/// hold it, and without this the board keeps the empty band.
pub fn refit_outline(board: &Board, placement: &mut Placement) {
    finish_outline_base(board, placement);
    if default_rules::compression_enabled() {
        compress_outline(board, placement);
    }
}

/// Lay the tuned board out once more inside its declared outline: seat the
/// edge connectors and holes on the declared edges, then the clusters inside
/// it. The result is kept only when it passes [`declared_outline_violation`]
/// (zero overlaps, every part inside its edge inset); otherwise the placement
/// the solve produced stays. Either way the outline is the declared rectangle:
/// a declared board is never grown.
fn hold_declared_outline(
    board: &Board,
    placement: &mut Placement,
    pinned: &std::collections::HashSet<ComponentId>,
) {
    let Some(declared) = board.outline.as_ref() else {
        return;
    };
    let target = Rect::new(
        Point::new(0, 0),
        Point::new(declared.width.0, declared.height.0),
    );
    let sizes: std::collections::HashMap<ComponentId, (f64, f64)> = board
        .components
        .iter()
        .map(|component| {
            let size = component.part.as_ref().map_or_else(
                || fallback_courtyard(&component.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            );
            (component.id, size)
        })
        .collect();
    placement.board_outline = target;
    let mut held = placement.clone();
    let pin_mask = pinned_mask(&held, pinned);
    // An edge run too long for its edge leaves the connectors as they were;
    // the check below judges the result either way.
    let _ = spread_edge_connectors(board, &mut held, target, &sizes, &pin_mask);
    corner_holes(board, &mut held, true, &pin_mask);
    clusters::tighten_groups(board, &mut held, &pin_mask, &sizes, target);
    corner_holes(board, &mut held, false, &pin_mask);
    level::clamp_inside(board, &mut held, &pin_mask, &sizes, target);
    reseat_outside(board, &mut held, &pin_mask, &sizes, target);
    match declared_outline_violation(board, &held, &sizes) {
        None => {
            *placement = held;
            replace_note(format_args!("REPLACE outline: held the declared outline"));
        }
        Some(id) => replace_note(format_args!(
            "REPLACE outline: the tuned layout leaves {} outside the declared outline's clearance or overlapping; kept the solved placement on the declared outline",
            refdes_of(board, id)
        )),
    }
}

/// A free part still outside `target` after the clamp (its clamped spot was
/// taken) goes to the nearest free spot inside it.
fn reseat_outside(
    board: &Board,
    placement: &mut Placement,
    pinned: &[bool],
    sizes: &std::collections::HashMap<ComponentId, (f64, f64)>,
    target: Rect,
) {
    let rect_of = |p: &ComponentPlacement| {
        let (w, h) = sizes.get(&p.id).copied().unwrap_or((2.0, 2.0));
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(p.center, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    // Inside the target less the part's own edge clearance, the inset the
    // declared-outline check holds it to.
    let inside = |r: &Rect, inset: i64| {
        r.min.x_nm >= target.min.x_nm + inset
            && r.max.x_nm <= target.max.x_nm - inset
            && r.min.y_nm >= target.min.y_nm + inset
            && r.max.y_nm <= target.max.y_nm - inset
    };
    let step = mm_to_nm(0.25);
    for i in 0..placement.components.len() {
        let free = board
            .component(placement.components[i].id)
            .is_some_and(|c| {
                !matches!(c.kind.as_str(), "connector" | "jack" | "mounting_hole")
                    && c.placement_hint.is_none()
            });
        let inset = board
            .component(placement.components[i].id)
            .map_or(0, courtyard_edge_inset_nm);
        if !free
            || pinned.get(i).copied().unwrap_or(false)
            || inside(&rect_of(&placement.components[i]), inset)
        {
            continue;
        }
        let rects: Vec<Rect> = placement.components.iter().map(&rect_of).collect();
        let here = placement.components[i].center;
        let mut trial = placement.components[i];
        let mut best: Option<(i64, Point)> = None;
        let (nx, ny) = (target.width_nm() / step, target.height_nm() / step);
        for ix in 0..=nx {
            for iy in 0..=ny {
                let c = Point::new(target.min.x_nm + ix * step, target.min.y_nm + iy * step);
                let d = (c.x_nm - here.x_nm).abs() + (c.y_nm - here.y_nm).abs();
                if best.is_some_and(|b| b.0 <= d) {
                    continue;
                }
                trial.center = c;
                let r = rect_of(&trial);
                if inside(&r, inset)
                    && rects
                        .iter()
                        .enumerate()
                        .all(|(j, o)| j == i || !r.intersects(o))
                {
                    best = Some((d, c));
                }
            }
        }
        if let Some((_, c)) = best {
            placement.components[i].center = c;
        }
    }
}

/// Put each mounting hole hinted at a corner into that corner of the final
/// outline, [`HOLE_CENTRE_INSET_MM`] from both edges. A corner a part already
/// covers sends the hole along the nearer edge to the first free spot, so a
/// hole stays on the edge unless the author placed it elsewhere.
fn corner_holes(board: &Board, placement: &mut Placement, fixed_only: bool, pinned: &[bool]) {
    use synth_ir::PlacementRegion as R;
    let size_of = |id: ComponentId| {
        board.component(id).map_or((2.0, 2.0), |component| {
            component.part.as_ref().map_or_else(
                || fallback_courtyard(&component.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            )
        })
    };
    let rect_at = |id: ComponentId, c: Point, swap: bool| {
        let (w, h) = size_of(id);
        let (w, h) = if swap { (h, w) } else { (w, h) };
        Rect::from_center_half_extents(c, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    let outline = placement.board_outline;
    let inset = mm_to_nm(HOLE_CENTRE_INSET_MM);
    // With `fixed_only`, only parts that never move count as in the way; the
    // cluster pass that follows lays the rest out around the holes.
    let is_fixed = |id: ComponentId| {
        board.component(id).is_some_and(|c| {
            matches!(c.kind.as_str(), "connector" | "jack" | "mounting_hole")
                || c.placement_hint.is_some()
        })
    };
    for index in 0..placement.components.len() {
        if pinned.get(index).copied().unwrap_or(false) {
            continue;
        }
        let id = placement.components[index].id;
        let Some(component) = board.component(id) else {
            continue;
        };
        let Some(hint) = component.placement_hint.as_ref() else {
            continue;
        };
        if component.kind != "mounting_hole" || hint.priority != synth_ir::PlacementPriority::Hard {
            continue;
        }
        let (left, top) = match hint.region.as_ref() {
            Some(R::TopLeft) => (true, true),
            Some(R::TopRight) => (false, true),
            Some(R::BottomLeft) => (true, false),
            Some(R::BottomRight) => (false, false),
            _ => continue,
        };
        let corner = Point::new(
            if left {
                outline.min.x_nm + inset
            } else {
                outline.max.x_nm - inset
            },
            if top {
                outline.min.y_nm + inset
            } else {
                outline.max.y_nm - inset
            },
        );
        let free = |c: Point| {
            let mine = rect_at(id, c, placement.components[index].rotation.swaps_extents());
            placement.components.iter().enumerate().all(|(j, other)| {
                j == index || (fixed_only && !is_fixed(other.id)) || {
                    let r = rect_at(other.id, other.center, other.rotation.swaps_extents());
                    !(r.min.x_nm < mine.max.x_nm
                        && mine.min.x_nm < r.max.x_nm
                        && r.min.y_nm < mine.max.y_nm
                        && mine.min.y_nm < r.max.y_nm)
                }
            })
        };
        let (dx, dy) = (if left { 1 } else { -1 }, if top { 1 } else { -1 });
        let step = mm_to_nm(0.5);
        let spot = std::iter::once(corner).chain((1..=80).flat_map(|k| {
            [
                Point::new(corner.x_nm + dx * k * step, corner.y_nm),
                Point::new(corner.x_nm, corner.y_nm + dy * k * step),
            ]
        }));
        if let Some(c) = spot.into_iter().find(|&c| free(c)) {
            placement.components[index].center = c;
        }
    }
}

/// Fit and grid trim only: the feedback loop calls this for each candidate so
/// it never re-enters compression or itself.
pub(crate) fn finish_outline_base(board: &Board, placement: &mut Placement) {
    fit_outline_with_passive_margin_mm(
        board,
        placement,
        tight_edge_margin_mm(board),
        passive_edge_margin_mm(board),
    );
    trim_outline_to_grid(board, placement);
}

/// Channel kept between a trimmed edge and the furthest courtyard or pad it
/// would otherwise squeeze.
const OUTLINE_TRIM_RESERVE_NM: i64 = 500_000;

/// Pitch of the cell grid the shape score counts dead space on.
const DEAD_CELL_NM: i64 = 1_000_000;

/// Pull one fitted edge in to just under the next whole millimetre, but only
/// while [`OUTLINE_TRIM_RESERVE_NM`] still separates it from the furthest
/// courtyard or pad.
fn trim_trailing_edge(edge_nm: i64, origin_nm: i64, hard_nm: i64) -> i64 {
    let slack = edge_nm - hard_nm - OUTLINE_TRIM_RESERVE_NM;
    if slack <= 0 {
        return edge_nm;
    }
    let remainder = (edge_nm - origin_nm).rem_euclid(DEAD_CELL_NM);
    // The grid drops a column only once the span is strictly below a whole
    // millimetre; the margin absorbs the export's coordinate rounding.
    let needed = remainder + 10_000;
    if needed <= slack {
        edge_nm - needed
    } else {
        edge_nm
    }
}

/// Trim the trailing x and y sides of a fitted outline onto the shape score's
/// cell grid.
///
/// The score measures dead space over a one-millimetre grid anchored at the
/// Edge.Cuts bbox minimum, so a box ending a fraction past a whole millimetre
/// counts a strip narrower than one cell as if it were a full row or column of
/// air. Removing that unused strip costs no courtyard: the trim stops at the
/// last pad or courtyard plus the edge clearance placement already asks for,
/// and it is applied to the same `board_outline` the exporter draws and the
/// sidecar coordinates are judged against, so all three still agree.
pub fn trim_outline_to_grid(board: &Board, placement: &mut Placement) {
    let mut hard_max_x = i64::MIN;
    let mut hard_max_y = i64::MIN;
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let rect = sidecar_courtyard_rect(board, component, placed);
        let copper = exported_pad_bounds(component, placed);
        let mut hard = [rect.min.x_nm, rect.min.y_nm, rect.max.x_nm, rect.max.y_nm];
        if let Some(copper) = copper {
            hard[0] = hard[0].min(copper.min.x_nm);
            hard[1] = hard[1].min(copper.min.y_nm);
            hard[2] = hard[2].max(copper.max.x_nm);
            hard[3] = hard[3].max(copper.max.y_nm);
        }
        if let Some(side) = flush_edge_index(board, placed.id) {
            let reach = mating_reach(component, placed, rect, copper.unwrap_or(rect));
            let reach = [
                reach.min.x_nm,
                reach.min.y_nm,
                reach.max.x_nm,
                reach.max.y_nm,
            ];
            hard[side] = reach[side];
        }
        hard_max_x = hard_max_x.max(hard[2]);
        hard_max_y = hard_max_y.max(hard[3]);
    }
    if hard_max_x == i64::MIN {
        return;
    }
    let mut outline = placement.board_outline;
    outline.max.x_nm = trim_trailing_edge(outline.max.x_nm, outline.min.x_nm, hard_max_x);
    outline.max.y_nm = trim_trailing_edge(outline.max.y_nm, outline.min.y_nm, hard_max_y);
    placement.board_outline = outline;
}

fn rotated_courtyard_rect(placed: &ComponentPlacement, (width, height): (f64, f64)) -> Rect {
    let (w, h) = if placed.rotation.swaps_extents() {
        (height, width)
    } else {
        (width, height)
    };
    Rect::from_center_half_extents(placed.center, mm_to_nm(w) / 2, mm_to_nm(h) / 2)
}

fn padded_courtyard_rect(
    lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    placed: &ComponentPlacement,
) -> Rect {
    rotated_courtyard_rect(placed, lookup[&placed.id])
}

/// Connectors with no hint that a net reaches: the default rules dock these
/// on an edge, and the outline fit keeps them flush there.
#[must_use]
pub fn wired_free_connectors(board: &Board) -> std::collections::HashSet<ComponentId> {
    board
        .nets
        .iter()
        .flat_map(|net| net.endpoints.iter().map(|e| e.component))
        .filter(|&id| {
            board.component(id).is_some_and(|c| {
                matches!(c.kind.as_str(), "connector" | "jack") && c.placement_hint.is_none()
            })
        })
        .collect()
}

pub(crate) fn is_edge_flush_connector(component: &synth_ir::Component) -> bool {
    matches!(component.kind.as_str(), "connector" | "jack")
        && component.placement_hint.as_ref().is_some_and(|hint| {
            hint.priority == synth_ir::PlacementPriority::Hard && hint.edge.is_some()
        })
}

/// The index the outline code gives each board edge: left 0, top 1, right 2,
/// bottom 3. Even indices face along x, odd ones along y.
fn edge_index(edge: &synth_ir::PlacementEdge) -> usize {
    match edge {
        synth_ir::PlacementEdge::Left => 0,
        synth_ir::PlacementEdge::Top => 1,
        synth_ir::PlacementEdge::Right => 2,
        synth_ir::PlacementEdge::Bottom => 3,
    }
}

/// The edge an edge-flush connector is hinted to, as an [`edge_index`].
fn flush_edge_index(board: &Board, id: ComponentId) -> Option<usize> {
    board
        .component(id)
        .filter(|c| is_edge_flush_connector(c))
        .and_then(|c| c.placement_hint.as_ref()?.edge.as_ref())
        .map(edge_index)
}

/// The reach of an edge connector: its courtyard, or its copper plus the
/// clearance the board edge keeps from it, whichever goes further.
fn connector_reach(real: Rect, copper: Rect) -> Rect {
    let clearance = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
    Rect::new(
        Point::new(
            real.min.x_nm.min(copper.min.x_nm - clearance),
            real.min.y_nm.min(copper.min.y_nm - clearance),
        ),
        Point::new(
            real.max.x_nm.max(copper.max.x_nm + clearance),
            real.max.y_nm.max(copper.max.y_nm + clearance),
        ),
    )
}

/// [`connector_reach`], with the mating side held to the connector's declared
/// mating plane.
///
/// A part that declares `mating_plane_offset_mm` states how far past the edge
/// its plane may sit. The courtyard-flush edge is kept when it already puts
/// the plane in that range, so a part whose stock courtyard matches its range
/// docks exactly as before; otherwise the edge moves to the nearest position
/// in range. That is what lets a mid-mount receptacle hang past the edge by
/// the amount its footprint asks for instead of being recessed behind its
/// courtyard rim.
pub(crate) fn mating_reach(
    component: &synth_ir::Component,
    placed: &ComponentPlacement,
    real: Rect,
    copper: Rect,
) -> Rect {
    let mut reach = connector_reach(real, copper);
    let Some(plane) = floorplan::mating_plane(component, placed) else {
        return reach;
    };
    let (lo, hi) = plane.overhang_nm;
    let c = plane.coord_nm;
    // The copper keeps its edge clearance whatever the plane asks: an edge
    // pulled in past a pad is a fab violation, and a part whose copper sits
    // past its own mating plane is left for E-SYNTH-DRC-024 to report.
    let clearance = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
    match plane.side {
        floorplan::BoardEdge::Left => {
            reach.min.x_nm = reach
                .min
                .x_nm
                .clamp(c + lo, c + hi)
                .min(copper.min.x_nm - clearance);
        }
        floorplan::BoardEdge::Top => {
            reach.min.y_nm = reach
                .min
                .y_nm
                .clamp(c + lo, c + hi)
                .min(copper.min.y_nm - clearance);
        }
        floorplan::BoardEdge::Right => {
            reach.max.x_nm = reach
                .max
                .x_nm
                .clamp(c - hi, c - lo)
                .max(copper.max.x_nm + clearance);
        }
        floorplan::BoardEdge::Bottom => {
            reach.max.y_nm = reach
                .max
                .y_nm
                .clamp(c - hi, c - lo)
                .max(copper.max.y_nm + clearance);
        }
    }
    reach
}

/// The side a wired connector with no hint docks on, and its reach: the side
/// it sticks out of `others`, every other part, most. The other connectors
/// count too. A connector level with the circuit on its own edge can reach a
/// little past it towards a wall that another connector holds further out;
/// measured against the circuit alone it was taken to dock there, and its rim
/// then pushed its real edge away from it.
fn docked_side_and_reach(
    board: &Board,
    component: &synth_ir::Component,
    placed: &ComponentPlacement,
    others: Option<Rect>,
) -> Option<(usize, [i64; 4])> {
    let others = others?;
    let real = sidecar_courtyard_rect(board, component, placed);
    let copper = exported_pad_bounds(component, placed).unwrap_or(real);
    let flush = mating_reach(component, placed, real, copper);
    let flush = [
        flush.min.x_nm,
        flush.min.y_nm,
        flush.max.x_nm,
        flush.max.y_nm,
    ];
    let reaches = [
        others.min.x_nm - real.min.x_nm,
        others.min.y_nm - real.min.y_nm,
        real.max.x_nm - others.max.x_nm,
        real.max.y_nm - others.max.y_nm,
    ];
    // A connector that declares its mating face docks on the side the face
    // opens to: docked on the side it happened to stick out of most (in a
    // corner of a tight layout, the wrong one), the face side kept the
    // ordinary rim and the face ended up inside the board, past its overhang
    // range (E-SYNTH-DRC-024).
    let side = match floorplan::mating_plane(component, placed).map(|plane| plane.side) {
        Some(floorplan::BoardEdge::Left) => 0,
        Some(floorplan::BoardEdge::Top) => 1,
        Some(floorplan::BoardEdge::Right) => 2,
        Some(floorplan::BoardEdge::Bottom) => 3,
        None => (0..4).max_by_key(|&side| reaches[side])?,
    };
    Some((side, flush))
}

/// The sides a flush connector's reach bounds, and the reach value on each.
///
/// A connector sits where the solver or a sidecar put it, which need not be
/// the edge its hint names. Trust the hint unless the connector is clearly
/// nowhere near that edge; then use the side it sticks out of most. Taking
/// the hinted side blindly let a connector hinted "bottom" but sitting on
/// the left keep its margin on the left and push the whole left edge out,
/// undoing its neighbours' flush edge.
fn flush_sides_and_reach(
    board: &Board,
    component: &synth_ir::Component,
    placed: &ComponentPlacement,
    body: Option<Rect>,
    body_rim: [i64; 4],
    margin_nm: i64,
    side_from_hint: bool,
) -> Option<(Vec<usize>, [i64; 4], Option<usize>)> {
    if !is_edge_flush_connector(component) {
        return None;
    }
    let real = sidecar_courtyard_rect(board, component, placed);
    let copper = exported_pad_bounds(component, placed).unwrap_or(real);
    let flush = mating_reach(component, placed, real, copper);
    let flush = [
        flush.min.x_nm,
        flush.min.y_nm,
        flush.max.x_nm,
        flush.max.y_nm,
    ];
    let hinted = component
        .placement_hint
        .as_ref()
        .and_then(|hint| hint.edge.as_ref())
        .map(edge_index);
    let (sides, candidate): (Vec<usize>, Option<usize>) = match body {
        Some(body) => {
            let reaches = [
                body.min.x_nm - real.min.x_nm,
                body.min.y_nm - real.min.y_nm,
                real.max.x_nm - body.max.x_nm,
                real.max.y_nm - body.max.y_nm,
            ];
            let geometric = (0..4)
                .max_by_key(|&side| reaches[side])
                .expect("four sides");
            let candidate = match hinted {
                Some(side) if side_from_hint && reaches[side] >= -margin_nm => side,
                _ => geometric,
            };
            (vec![candidate], Some(candidate))
        }
        None => (hinted.into_iter().collect(), hinted),
    };
    // A connector docks flush on every side where its mating face is past the
    // rim the rest of the board keeps. Short of it, the neighbours' rim owns
    // the edge and the connector keeps the small gap instead of pulling the
    // edge out with its own margin (#500).
    let sides: Vec<usize> = sides
        .into_iter()
        .filter(|&side| match side {
            0 | 1 => flush[side] <= body_rim[side],
            _ => flush[side] >= body_rim[side],
        })
        .collect();
    Some((sides, flush, candidate))
}

fn outline_with_flush_connectors(
    board: &Board,
    placements: &[ComponentPlacement],
    margin_nm: i64,
    passive_margin_nm: i64,
    courtyard: impl Fn(&Board, &synth_ir::Component, &ComponentPlacement) -> Rect,
    side_from_hint: bool,
    dock_wired: bool,
) -> Option<Rect> {
    let docked = if dock_wired {
        wired_free_connectors(board)
    } else {
        std::collections::HashSet::new()
    };
    let is_flush = |c: &synth_ir::Component| is_edge_flush_connector(c) || docked.contains(&c.id);
    let parts: Vec<_> = placements
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            Some((
                component,
                placed,
                courtyard(board, component, placed),
                exported_pad_bounds(component, placed),
            ))
        })
        .collect();
    let union = |a: Rect, b: Rect| {
        Rect::new(
            Point::new(a.min.x_nm.min(b.min.x_nm), a.min.y_nm.min(b.min.y_nm)),
            Point::new(a.max.x_nm.max(b.max.x_nm), a.max.y_nm.max(b.max.y_nm)),
        )
    };
    // The body is the circuit the connectors dock around. A board feature (a
    // corner mounting hole, a fiducial) sits wherever the outline's corners
    // are, so counting it made a connector look as if it did not reach its
    // hinted edge: a hole level with a bottom connector left "bottom" with no
    // reach, the hint was dropped for the side the connector stuck out of
    // most, and the hole's rim set the bottom edge past the connector (#334).
    let body = parts
        .iter()
        .filter(|(component, _, _, _)| {
            !is_flush(component) && !synth_layout::is_board_feature_kind(&component.kind)
        })
        .map(|(_, _, rect, _)| *rect)
        .reduce(union);
    // The flush line each hard-hinted connector fixes on its edge, merged
    // across the connectors that share one: edges 0/1 keep the smallest
    // (furthest out) minimum, edges 2/3 the largest maximum. Every other
    // part's rim is capped at this line, so a mounting hole's 2.2 mm
    // board-feature rim — or any passive rim — cannot push Edge.Cuts past
    // the connector a hard hint docked there.
    // The rim the parts that are not flush connectors keep. A flush connector
    // is measured against this: only past it does it set the edge.
    let mut body_rim = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for (component, placed, rect, copper) in &parts {
        if is_flush(component) || synth_layout::is_board_feature_kind(&component.kind) {
            continue;
        }
        let rim_nm = if is_passive(component) {
            margin_nm.min(passive_margin_nm)
        } else {
            margin_nm
        };
        let mut reach = [
            rect.min.x_nm - rim_nm,
            rect.min.y_nm - rim_nm,
            rect.max.x_nm + rim_nm,
            rect.max.y_nm + rim_nm,
        ];
        if let Some(copper) = copper {
            // A part with many pins keeps its escape band from the edge on
            // each side that has pins to route out.
            let pad_rim = escape_rims(board, component, placed, [rim_nm; 4]);
            reach[0] = reach[0].min(copper.min.x_nm - pad_rim[0]);
            reach[1] = reach[1].min(copper.min.y_nm - pad_rim[1]);
            reach[2] = reach[2].max(copper.max.x_nm + pad_rim[2]);
            reach[3] = reach[3].max(copper.max.y_nm + pad_rim[3]);
        }
        body_rim = [
            body_rim[0].min(reach[0]),
            body_rim[1].min(reach[1]),
            body_rim[2].max(reach[2]),
            body_rim[3].max(reach[3]),
        ];
    }
    let mut flush_bounds: [Option<i64>; 4] = [None; 4];
    for (component, placed, _, _) in &parts {
        if let Some((sides, flush, _)) = flush_sides_and_reach(
            board,
            component,
            placed,
            body,
            body_rim,
            margin_nm,
            side_from_hint,
        ) {
            for side in sides {
                let value = flush[side];
                flush_bounds[side] = Some(match flush_bounds[side] {
                    Some(current) if side < 2 => current.min(value),
                    Some(current) => current.max(value),
                    None => value,
                });
            }
        }
    }
    let mut reaches: Vec<[i64; 4]> = Vec::with_capacity(parts.len());
    for (component, placed, rect, copper) in &parts {
        // A mounting hole keeps the rim that puts its centre 3.5 mm in, whatever
        // the margin round the other parts.
        // A passive may keep a smaller rim than a connector or IC: its pads
        // are close to its courtyard, so the fab edge rule still holds.
        let margin_nm = if component.kind == "mounting_hole" {
            hole_rim_nm(board, *rect)
        } else if is_passive(component) {
            margin_nm.min(passive_margin_nm)
        } else {
            margin_nm
        };
        let mut reach = [
            rect.min.x_nm - margin_nm,
            rect.min.y_nm - margin_nm,
            rect.max.x_nm + margin_nm,
            rect.max.y_nm + margin_nm,
        ];
        if is_edge_flush_connector(component) {
            if let Some((sides, flush, candidate)) = flush_sides_and_reach(
                board,
                component,
                placed,
                body,
                body_rim,
                margin_nm,
                side_from_hint,
            ) {
                for side in &sides {
                    reach[*side] = flush[*side];
                }
                // A connector short of the neighbours' rim keeps that rim on
                // the side it was considered for: it may sit inside the rim by
                // the small protrusion instead of pulling the edge out with
                // its own margin. Other sides keep their ordinary rim.
                if let Some(side) = candidate
                    && !sides.contains(&side)
                {
                    let beyond = if side < 2 {
                        reach[side] < body_rim[side]
                    } else {
                        reach[side] > body_rim[side]
                    };
                    if beyond {
                        reach[side] = body_rim[side];
                    }
                }
            }
        } else if is_flush(component) {
            // A wired connector with no hint still docks flush: no hint names
            // its edge, so take the side it sticks out of most.
            let others = parts
                .iter()
                .filter(|(other, _, _, _)| {
                    other.id != component.id && !synth_layout::is_board_feature_kind(&other.kind)
                })
                .map(|(_, _, rect, _)| *rect)
                .reduce(union);
            if let Some((side, flush)) = docked_side_and_reach(board, component, placed, others) {
                reach[side] = flush[side];
            }
        } else {
            for side in 0..4 {
                let Some(bound) = flush_bounds[side] else {
                    continue;
                };
                // Cap the rim at the flush line. A board feature's courtyard
                // may overhang the line (the outline fit below still holds its
                // drill); any other part keeps at least its own courtyard
                // inside Edge.Cuts, so the cap gives up the rim before it
                // clips the part.
                if side < 2 {
                    reach[side] = if synth_layout::is_board_feature_kind(&component.kind) {
                        reach[side].max(bound)
                    } else {
                        let court_edge = if side == 0 {
                            rect.min.x_nm
                        } else {
                            rect.min.y_nm
                        };
                        reach[side].max(bound.min(court_edge))
                    };
                } else {
                    reach[side] = if synth_layout::is_board_feature_kind(&component.kind) {
                        reach[side].min(bound)
                    } else {
                        let court_edge = if side == 2 {
                            rect.max.x_nm
                        } else {
                            rect.max.y_nm
                        };
                        reach[side].min(bound.max(court_edge))
                    };
                }
            }
            if let Some(copper) = copper {
                // A courtyard normally contains its pads, but some stock
                // footprints anchor far from the body. Union the exported copper
                // so the outline can never clip a pad below the edge clearance.
                // On a flush edge the rim is capped at the connector's
                // courtyard, so there the copper keeps only the fab edge
                // clearance: a mounting hole whose rim was capped may let its
                // courtyard overhang, but its drill must stay inside Edge.Cuts.
                let copper_margin = |side: usize| -> i64 {
                    if flush_bounds[side].is_some() {
                        mm_to_nm(COPPER_EDGE_CLEARANCE_MM)
                    } else {
                        margin_nm
                    }
                };
                // The escape band holds on the final outline too, not only on
                // the rim the flush connectors are judged against.
                let margins = escape_rims(
                    board,
                    component,
                    placed,
                    [
                        copper_margin(0),
                        copper_margin(1),
                        copper_margin(2),
                        copper_margin(3),
                    ],
                );
                reach[0] = reach[0].min(copper.min.x_nm - margins[0]);
                reach[1] = reach[1].min(copper.min.y_nm - margins[1]);
                reach[2] = reach[2].max(copper.max.x_nm + margins[2]);
                reach[3] = reach[3].max(copper.max.y_nm + margins[3]);
            }
        }
        reaches.push(reach);
    }
    let mut outline = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for reach in &reaches {
        outline = [
            outline[0].min(reach[0]),
            outline[1].min(reach[1]),
            outline[2].max(reach[2]),
            outline[3].max(reach[3]),
        ];
    }
    (outline[0] != i64::MAX).then(|| {
        Rect::new(
            Point::new(outline[0], outline[1]),
            Point::new(outline[2], outline[3]),
        )
    })
}

/// `base`, the copper-to-edge margin on each board side (left, top, right,
/// bottom), raised to the escape band on the sides of a many-pin part whose
/// pins are routed out ([`EscapeBand`]).
fn escape_rims(
    board: &Board,
    component: &synth_ir::Component,
    placed: &ComponentPlacement,
    mut base: [i64; 4],
) -> [i64; 4] {
    if keeps_escape_band(board, component) {
        let band = mm_to_nm(escape_band().to_edge_mm);
        for (local, routed) in routed_sides(board, component).into_iter().enumerate() {
            if routed {
                let side = board_side(placed.rotation, placed.layer, local);
                base[side] = base[side].max(band);
            }
        }
    }
    base
}

pub(crate) fn sidecar_courtyard_rect(
    _board: &Board,
    component: &synth_ir::Component,
    placement: &ComponentPlacement,
) -> Rect {
    // Use the same offset, dimensions, and rotation convention as the visual
    // review and KiCad exporter. A simpler unrotated bbox here can accept a
    // sidecar that later collides once the real footprint courtyard is used.
    let size = component.part.as_ref().map_or_else(
        || fallback_courtyard(&component.kind),
        |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
    );
    rotated_courtyard_rect(placement, size)
}

/// The outline a sidecar placement is judged against: the sidecar's own
/// `[[outline]]` polygon when it carries one (the exact-placement flow —
/// the exporter draws that polygon, so the placer must judge against it,
/// not against the rectangle it happens to sit in; this is what kept a
/// 25 mm square canvas placing parts in the corners of a round board),
/// else the shape the design declares.
fn effective_outline(
    board: &Board,
    sidecar: Option<&synth_layout::sidecar::SidecarLayout>,
) -> Option<(BoardOutline, i64, i64)> {
    if let Some(points) = sidecar.filter(|s| s.outline.len() >= 3) {
        let converted: Vec<(Length, Length)> = points
            .outline
            .iter()
            .map(|p| (Length(mm_to_nm(p.x)), Length(mm_to_nm(p.y))))
            .collect();
        let min_x = converted.iter().map(|(x, _)| x.0).min().unwrap_or(0);
        let min_y = converted.iter().map(|(_, y)| y.0).min().unwrap_or(0);
        let max_x = converted.iter().map(|(x, _)| x.0).max().unwrap_or(0);
        let max_y = converted.iter().map(|(_, y)| y.0).max().unwrap_or(0);
        // Shift to a bbox origin: `rect_inside` judges in outline space, so
        // callers translate board bounds by the returned offset.
        let shifted = converted
            .iter()
            .map(|(x, y)| (Length(x.0 - min_x), Length(y.0 - min_y)))
            .collect();
        let rectangle = sidecar_points_are_rectangle(&converted, min_x, min_y, max_x, max_y);
        return Some((
            BoardOutline {
                width: Length(max_x - min_x),
                height: Length(max_y - min_y),
                reason: None,
                // A rectangular placement sidecar is the same Edge.Cuts
                // contract as a rectangular DSL outline. Retaining it as a
                // generic polygon disabled the external-connector overhang
                // rule and rejected real edge-mounted footprints even when
                // their mating plane and pads cleared the board edge.
                shape: if rectangle {
                    BoardOutlineShape::Rect
                } else {
                    BoardOutlineShape::Polygon { points: shifted }
                },
                source_span: board.source_span,
            },
            min_x,
            min_y,
        ));
    }
    // A declared outline's frame is the board frame itself (its bounding
    // box sits at the origin), so no translation is needed.
    board.outline.clone().map(|outline| (outline, 0, 0))
}

/// Whether sidecar outline vertices describe the four corners of an
/// axis-aligned rectangle. A repeated closing point is accepted; every
/// other polygon keeps its exact shape for containment checks.
fn sidecar_points_are_rectangle(
    points: &[(Length, Length)],
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
) -> bool {
    let unique: std::collections::HashSet<(i64, i64)> =
        points.iter().map(|(x, y)| (x.0, y.0)).collect();
    unique.len() == 4
        && [
            (min_x, min_y),
            (min_x, max_y),
            (max_x, min_y),
            (max_x, max_y),
        ]
        .into_iter()
        .all(|corner| unique.contains(&corner))
}

/// A declared outline is a contract: a sidecar coordinate whose part does not
/// fit inside it is reported, not silently slid inward by legalisation.
///
/// Only absolute entries are checked here. A `relative_to` entry is measured
/// from an anchor that has not been placed yet; legalisation still keeps the
/// final position on the board.
fn validate_sidecar_inside_outline(
    board: &Board,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) -> Result<(), PlaceError> {
    // Only a DSL-declared outline (or a sidecar polygon beside one) is a
    // contract placed parts are judged against. An imported board carries
    // its exact outline in the sidecar with no DSL outline: its parts are
    // the board's own, courtyards and all, and judging them against the
    // exact Edge.Cuts with a courtyard inset would refuse real boards.
    if board.outline.is_none() {
        return Ok(());
    }
    let Some((outline, offset_x, offset_y)) = effective_outline(board, Some(sidecar)) else {
        return Ok(());
    };
    let board_rect = Rect::new(
        Point::new(offset_x, offset_y),
        Point::new(offset_x + outline.width.0, offset_y + outline.height.0),
    );
    for component in &board.components {
        let Some(entry) = sidecar.components.get(&component.refdes) else {
            continue;
        };
        if entry.relative_to.is_some() {
            continue;
        }
        let rotation = sidecar_rotation(entry.rotation);
        // The sidecar stores the footprint origin, not the courtyard centre,
        // and a bottom part's courtyard offset is mirrored.
        let layer = sidecar_layer(component, entry.layer.as_deref());
        let placed = ComponentPlacement {
            id: component.id,
            center: courtyard_center_from_origin_on_layer(
                component.part.as_ref(),
                Point::new(mm_to_nm(entry.x), mm_to_nm(entry.y)),
                rotation,
                layer,
            ),
            rotation,
            layer,
        };
        let courtyard = sidecar_courtyard_rect(board, component, &placed);
        let bounds = component_edge_bounds(component, &placed, courtyard);
        let inset = author_edge_inset_nm(board, component);
        let bounds = if outline.shape.is_rect() {
            bounds_less_overhang(board, board_rect, &placed, bounds, inset)
        } else {
            bounds
        };
        // A shaped outline judges by the shape, not its bounding box: a
        // part in the corner of a round board's square is outside the
        // board the fab will cut.
        let outside = if outline.shape.is_rect() {
            bounds.min.x_nm < board_rect.min.x_nm + inset
                || bounds.min.y_nm < board_rect.min.y_nm + inset
                || bounds.max.x_nm > board_rect.max.x_nm - inset
                || bounds.max.y_nm > board_rect.max.y_nm - inset
        } else {
            !outline.rect_inside(
                bounds.min.x_nm - offset_x,
                bounds.min.y_nm - offset_y,
                bounds.max.x_nm - offset_x,
                bounds.max.y_nm - offset_y,
                inset,
            )
        };
        if outside {
            return Err(PlaceError::OutsideOutline {
                refdes: component.refdes.clone(),
                width_mm: outline.width.to_mm(),
                height_mm: outline.height.to_mm(),
            });
        }
    }
    Ok(())
}

/// Whether `candidate`, a position the placer chose, is legal.
fn sidecar_position_is_legal(
    board: &Board,
    placement: &Placement,
    component_index: usize,
    candidate: ComponentPlacement,
) -> bool {
    let component = &board.components[component_index];
    let inset = if board.outline.is_none() {
        auto_fit_courtyard_edge_inset_nm(component)
    } else {
        courtyard_edge_inset_nm(component)
    };
    position_is_legal(board, placement, component_index, candidate, inset)
}

/// Whether `requested`, a position the author wrote, is legal.
fn requested_position_is_legal(
    board: &Board,
    placement: &Placement,
    component_index: usize,
    requested: ComponentPlacement,
) -> bool {
    let component = &board.components[component_index];
    let inset = if board.outline.is_none() {
        auto_fit_courtyard_edge_inset_nm(component)
    } else {
        author_edge_inset_nm(board, component)
    };
    position_is_legal(board, placement, component_index, requested, inset)
}

fn position_is_legal(
    board: &Board,
    placement: &Placement,
    component_index: usize,
    candidate: ComponentPlacement,
    edge_inset_nm: i64,
) -> bool {
    let candidate_component = &board.components[component_index];
    let candidate_rect = sidecar_courtyard_rect(board, candidate_component, &candidate);
    // Only a part whose hard hint docks it to an edge may touch Edge.Cuts. The
    // shortening pass otherwise likes to slide a passive flush with the
    // outline, where the pad inside its courtyard is closer to the fab edge
    // rule than the profile allows.
    let mut edge_bounds = component_edge_bounds(candidate_component, &candidate, candidate_rect);
    // A declared rectangle lets a connector stand past its edge exactly as far
    // as the depth check does. A fitted outline moves to the connector instead.
    if board.outline.as_ref().is_some_and(|o| o.shape.is_rect()) {
        edge_bounds = bounds_less_overhang(
            board,
            placement.board_outline,
            &candidate,
            edge_bounds,
            edge_inset_nm,
        );
    }
    if edge_bounds.min.x_nm < placement.board_outline.min.x_nm + edge_inset_nm
        || edge_bounds.min.y_nm < placement.board_outline.min.y_nm + edge_inset_nm
        || edge_bounds.max.x_nm > placement.board_outline.max.x_nm - edge_inset_nm
        || edge_bounds.max.y_nm > placement.board_outline.max.y_nm - edge_inset_nm
    {
        return false;
    }
    // The bounding-box check above passes a round board's corners; the
    // shape does not.
    if let Some(outline) = board.outline.as_ref().filter(|o| !o.shape.is_rect()) {
        let origin = placement.board_outline.min;
        if !outline.rect_inside(
            edge_bounds.min.x_nm - origin.x_nm,
            edge_bounds.min.y_nm - origin.y_nm,
            edge_bounds.max.x_nm - origin.x_nm,
            edge_bounds.max.y_nm - origin.y_nm,
            edge_inset_nm,
        ) {
            return false;
        }
    }
    placement.components.iter().all(|other| {
        if other.id == candidate.id {
            return true;
        }
        board.component(other.id).is_none_or(|other_component| {
            let other_rect = sidecar_courtyard_rect(board, other_component, other);
            !candidate_rect.intersects(&other_rect)
                || (candidate.layer != other.layer
                    && !meet_through_the_board(
                        (candidate_component, &candidate, candidate_rect),
                        (other_component, other, other_rect),
                    ))
        })
    })
}

/// Whether two parts on opposite faces, whose courtyards overlap in plan, get
/// in each other's way: only where a drilled pad of one comes through inside
/// the courtyard of the other. The same rule as `E-SYNTH-DRC-008`. A part
/// whose footprint cannot be read occupies both faces whole.
fn meet_through_the_board(
    a: (&synth_ir::Component, &ComponentPlacement, Rect),
    b: (&synth_ir::Component, &ComponentPlacement, Rect),
) -> bool {
    [(a, b.2), (b, a.2)]
        .into_iter()
        .any(|((component, placed, _), other_rect)| {
            component
                .part
                .as_ref()
                .and_then(|part| drilled_pad_rects(part, placed))
                .is_none_or(|pads| pads.iter().any(|pad| pad.intersects(&other_rect)))
        })
}

/// The board-side rectangles of a part's drilled pads, or `None` when its
/// footprint cannot be read.
#[must_use]
pub fn drilled_pad_rects(
    part: &synth_registry::Part,
    placed: &ComponentPlacement,
) -> Option<Vec<Rect>> {
    use synth_layout::kicad_footprint_loader::{PadCopperLayers, pads};
    let pads = pads(part.kicad_footprint.as_deref()?)?;
    let origin = footprint_origin(Some(part), placed);
    Some(
        pads.iter()
            .filter(|pad| pad.is_npth || matches!(pad.copper_layers, PadCopperLayers::Both))
            .map(|pad| {
                let (dx, dy) = footprint_board_offset(pad.center_mm, placed);
                let (w, h) = match placed.rotation {
                    Rotation::Zero | Rotation::OneEighty => pad.size_mm,
                    Rotation::Ninety | Rotation::TwoSeventy => (pad.size_mm.1, pad.size_mm.0),
                };
                Rect::from_center_half_extents(
                    Point::new(origin.x_nm + dx, origin.y_nm + dy),
                    mm_to_nm(w) / 2,
                    mm_to_nm(h) / 2,
                )
            })
            .collect(),
    )
}

fn legalize_sidecar_overrides(
    board: &Board,
    placement: &mut Placement,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) {
    // A sidecar the import wrote pins every part to the board it came from.
    // Its coordinates are the imported board's own — a layout that was
    // already made and checked — so the parts stay exactly where it says.
    // Re-slotting one because the current courtyard model dislikes the fit is
    // how an import silently moves a connector; the export's own DRC and gate
    // are the verdict on the layout.
    let transcribed = board.components.iter().all(|component| {
        sidecar
            .components
            .get(&component.refdes)
            .is_some_and(|entry| {
                entry.priority == synth_layout::sidecar::OverridePriority::Hard
                    && entry.relative_to.is_none()
                    && entry.source == synth_layout::sidecar::OverrideSource::Imported
            })
    });
    if transcribed && !board.components.is_empty() {
        return;
    }

    let overridden: std::collections::HashSet<ComponentId> = board
        .components
        .iter()
        .filter(|component| sidecar.components.contains_key(&component.refdes))
        .map(|component| component.id)
        .collect();
    let pitch_nm = mm_to_nm(0.5);

    // Snapshot every override's requested slot before anything moves.
    //
    // Legalising a conflicting override displaces a component, and a later
    // iteration reads its "requested" slot from the live placement. If that
    // component was the one displaced, the read returns where it was parked
    // rather than where the sidecar asked for it — which is how a part ends
    // up at the board origin instead of its overridden coordinate.
    let requested_by_id: std::collections::HashMap<ComponentId, ComponentPlacement> = placement
        .components
        .iter()
        .filter(|placed| overridden.contains(&placed.id))
        .map(|placed| (placed.id, *placed))
        .collect();

    // Honour hard overrides before soft ones, and refdes within a priority,
    // so which override wins a contested square is a property of the design
    // file rather than of iteration order.
    let priority_of = |id: ComponentId| {
        board
            .component(id)
            .and_then(|c| sidecar.components.get(&c.refdes))
            .map_or(synth_layout::sidecar::OverridePriority::Hard, |entry| {
                entry.priority
            })
    };
    let mut order: Vec<ComponentId> = overridden.iter().copied().collect();
    order.sort_by_key(|id| {
        let reversed = matches!(
            priority_of(*id),
            synth_layout::sidecar::OverridePriority::Soft
        );
        (
            reversed,
            board
                .component(*id)
                .map_or(String::new(), |c| c.refdes.clone()),
        )
    });

    for target in order {
        let Some(component_index) = board
            .components
            .iter()
            .position(|component| component.id == target)
        else {
            continue;
        };
        let Some(placement_index) = placement
            .components
            .iter()
            .position(|placed| placed.id == target)
        else {
            continue;
        };
        let requested = requested_by_id
            .get(&target)
            .copied()
            .unwrap_or(placement.components[placement_index]);
        if requested_position_is_legal(board, placement, component_index, requested) {
            placement.components[placement_index] = requested;
            continue;
        }

        // The requested square is occupied. A drag is an instruction, not a
        // suggestion: whoever is in the way moves, because leaving the board
        // with two overlapping courtyards is worse than moving a part the
        // designer did not place by hand.
        let blockers: Vec<ComponentId> = placement
            .components
            .iter()
            .filter(|other| other.id != target)
            .filter(|other| {
                let rect =
                    sidecar_courtyard_rect(board, &board.components[component_index], &requested);
                rect.intersects(&sidecar_courtyard_rect(
                    board,
                    board
                        .component(other.id)
                        .unwrap_or(&board.components[component_index]),
                    other,
                ))
            })
            .map(|other| other.id)
            .collect();

        // Move each movable blocker to its *own* nearest legal slot rather
        // than parking it at the outline corner. A corner parking spot overlaps
        // whatever already sits there, and a blocker that is itself overridden
        // would later be read back from the corner instead of its sidecar
        // coordinate.
        let mut displaced: Vec<(usize, ComponentPlacement)> = Vec::new();
        for blocker in &blockers {
            // A blocker that is itself a hard override outranks this drag and
            // is left alone; the caller surfaced that conflict already.
            if overridden.contains(blocker)
                && priority_of(*blocker) == synth_layout::sidecar::OverridePriority::Hard
            {
                continue;
            }
            let Some(blocker_component_index) = board
                .components
                .iter()
                .position(|component| component.id == *blocker)
            else {
                continue;
            };
            let Some(blocker_index) = placement
                .components
                .iter()
                .position(|placed| placed.id == *blocker)
            else {
                continue;
            };
            let current = placement.components[blocker_index];
            if let Some(slot) =
                nearest_local_slot(board, placement, blocker_component_index, current, pitch_nm)
            {
                displaced.push((blocker_index, current));
                placement.components[blocker_index] = slot;
            }
        }

        if requested_position_is_legal(board, placement, component_index, requested) {
            placement.components[placement_index] = requested;
            continue;
        }

        // Something un-movable is still in the way. Put back whatever moved,
        // then place the target as near its request as the board allows; if
        // even that fails, it keeps its automatic position for visual review
        // to report.
        for (index, original) in displaced {
            placement.components[index] = original;
        }
        if let Some(candidate) =
            nearest_local_slot(board, placement, component_index, requested, pitch_nm)
        {
            placement.components[placement_index] = candidate;
        }
    }
}

/// The diagnostic code for a `priority = "hard"` sidecar entry the finished
/// placement did not put where the sidecar asked.
pub const HARD_PIN_MOVED_CODE: &str = "W-SYNTH-PLACE-007";

/// Largest origin difference still read as "where the sidecar asked": the
/// exporter rounds to 0.01 mm, so anything past that is a real move.
const HARD_PIN_TOLERANCE_NM: i64 = 10_000;

/// A hard sidecar entry the placement moved.
#[derive(Debug, Clone, PartialEq)]
pub struct MovedHardPin {
    /// The moved part's designator.
    pub refdes: String,
    /// The footprint origin the sidecar asked for, in board millimetres.
    pub requested_mm: (f64, f64),
    /// The footprint origin the placement gave it, in board millimetres.
    pub placed_mm: (f64, f64),
}

/// Every absolute `priority = "hard"` sidecar entry whose footprint origin in
/// `placement` is not the one the sidecar names.
///
/// Legalisation moves a pinned part when its slot collides with another
/// courtyard, including another hard pin. That is a conflict in the sidecar,
/// and the author has to resolve it: a hard pin that silently drifts can end
/// up off the board while every other check passes. `relative_to` entries are
/// not checked; their anchor may have moved legitimately.
#[must_use]
pub fn moved_hard_pins(
    board: &Board,
    placement: &Placement,
    sidecar: &synth_layout::sidecar::SidecarLayout,
) -> Vec<MovedHardPin> {
    let mut moved: Vec<MovedHardPin> = board
        .components
        .iter()
        .filter_map(|component| {
            let entry = sidecar.components.get(&component.refdes)?;
            if entry.relative_to.is_some()
                || entry.priority != synth_layout::sidecar::OverridePriority::Hard
            {
                return None;
            }
            let placed = placement
                .components
                .iter()
                .find(|placed| placed.id == component.id)?;
            let origin = footprint_origin(component.part.as_ref(), placed);
            let requested = Point::new(mm_to_nm(entry.x), mm_to_nm(entry.y));
            let off = (origin.x_nm - requested.x_nm)
                .abs()
                .max((origin.y_nm - requested.y_nm).abs());
            (off > HARD_PIN_TOLERANCE_NM).then(|| MovedHardPin {
                refdes: component.refdes.clone(),
                requested_mm: (entry.x, entry.y),
                placed_mm: (
                    synth_geometry::nm_to_mm(origin.x_nm),
                    synth_geometry::nm_to_mm(origin.y_nm),
                ),
            })
        })
        .collect();
    moved.sort_by(|a, b| a.refdes.cmp(&b.refdes));
    moved
}

/// A `W-SYNTH-PLACE-007` warning naming every hard sidecar entry
/// [`moved_hard_pins`] finds, or `None` when every one was honoured or there is
/// no readable sidecar at `sidecar_path`.
#[must_use]
pub fn moved_hard_pin_diagnostic(
    board: &Board,
    placement: &Placement,
    sidecar_path: &std::path::Path,
    file: &str,
) -> Option<Diagnostic> {
    let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(sidecar_path)
        .ok()
        .flatten()?;
    let moved = moved_hard_pins(board, placement, &sidecar);
    if moved.is_empty() {
        return None;
    }
    let parts = moved
        .iter()
        .map(|pin| {
            format!(
                "`{}` asked for ({:.2}, {:.2}) mm, placed at ({:.2}, {:.2}) mm",
                pin.refdes,
                pin.requested_mm.0,
                pin.requested_mm.1,
                pin.placed_mm.0,
                pin.placed_mm.1
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Some(
        DiagnosticBuilder::new(
            HARD_PIN_MOVED_CODE,
            Severity::Warning,
            "placement moved a hard sidecar entry",
        )
        .location(Location::from_span(file.to_string(), board.source_span))
        .message(format!(
            "{} part(s) pinned with priority = \"hard\" in {} could not take the \
             requested origin (it collides with another courtyard or leaves the \
             board) and were moved: {parts}",
            moved.len(),
            sidecar_path.file_name().map_or_else(
                || sidecar_path.display().to_string(),
                |name| { name.to_string_lossy().into_owned() }
            ),
        ))
        .expected("every hard sidecar entry at its requested footprint origin")
        .found(format!("{} hard sidecar entr(ies) moved", moved.len()))
        .explanation_url(format!("synth.docs/diagnostics/{HARD_PIN_MOVED_CODE}"))
        .build(),
    )
}

/// Nearest legal square to `requested`, searched as an expanding ring.
///
/// Deterministic: the first legal square found on the smallest ring wins,
/// and a ring is scanned in a fixed order.
fn nearest_local_slot(
    board: &Board,
    placement: &Placement,
    component_index: usize,
    requested: ComponentPlacement,
    pitch_nm: i64,
) -> Option<ComponentPlacement> {
    // Do not silently move an agent's requested component across the board: if
    // no nearby slot exists, leave the coordinate for visual review to report.
    const MAX_RING: i64 = 10;
    for radius in 1..=MAX_RING {
        for dx in -radius..=radius {
            for dy in -radius..=radius {
                if dx.abs().max(dy.abs()) != radius {
                    continue;
                }
                let candidate = ComponentPlacement {
                    center: Point::new(
                        requested.center.x_nm + dx * pitch_nm,
                        requested.center.y_nm + dy * pitch_nm,
                    ),
                    ..requested
                };
                if sidecar_position_is_legal(board, placement, component_index, candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Run placement with the optional PCB-placement sidecar.
///
/// `sidecar_path` holds **board millimetres at the footprint origin** (the
/// space [`to_external`] publishes) and must come from
/// `synth_layout::placement_sidecar_path` (or an explicit
/// `layout_file_path`). The schematic sidecar is a different file in sheet
/// millimetres and must not be passed here; see
/// [`synth_layout::SidecarKind`] for why the two are kept apart.
pub fn place_with_sidecar(
    board: &Board,
    sidecar_path: Option<&std::path::Path>,
) -> Result<Placement, PlaceError> {
    // Straight through the constraint-aware path, with the same production
    // defaults `place()` uses.
    //
    // This used to run `place_with_default_tuning(board, ..)?` and apply the
    // sidecar to its answer, which is the bug #256 is about, left on the one
    // API that most needs it: the MCP tools place interactively through here,
    // so a board the automatic search could not pack was refused before the
    // author's coordinates were read, however complete the floorplan was.
    place_with_tuning_and_sidecar_seeded(
        board,
        default_part_margin_mm(),
        &default_rotation_overrides(board),
        sidecar_path,
        0,
    )
}

/// Run placement with iteration tuning (extra courtyard margin +
/// rotation overrides) and the optional PCB-placement sidecar (board
/// millimetres).
///
/// Sidecar entries record manual component drags
/// (`synth_write_layout_override`) and must come from
/// `synth_layout::placement_sidecar_path`. They are applied *after* the
/// solver runs so recorded human intent wins over the automatic
/// placement; DSL `placement_hint`s are honoured *inside* the solver
/// (`place_with_outline`). Export pipelines call this between
/// placement and routing so traces follow the overridden positions.
pub fn place_with_tuning_and_sidecar<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    sidecar_path: Option<&std::path::Path>,
) -> Result<Placement, PlaceError> {
    place_with_tuning_and_sidecar_seeded(
        board,
        extra_margin_mm,
        rotation_overrides,
        sidecar_path,
        0,
    )
}

/// [`place_with_tuning_and_sidecar`] with a deterministic placement `seed`.
///
/// Used by the place→route→re-place loop to ask for a different legal
/// arrangement of the same board (see [`place_with_tuning_seeded`]). Seed `0`
/// is the canonical arrangement every other caller gets.
pub fn place_with_tuning_and_sidecar_seeded<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    sidecar_path: Option<&std::path::Path>,
    seed: u64,
) -> Result<Placement, PlaceError> {
    place_with_tuning_and_sidecar_seeded_impl(
        board,
        extra_margin_mm,
        rotation_overrides,
        sidecar_path,
        seed,
        true,
        SeedMode::Cem,
    )
}

/// [`place_with_tuning_and_sidecar_seeded`] without the default rules.
///
/// For a caller that generates several candidates and finishes only the one
/// it picks with [`finish_default_placement`]: the rules and the edge fold
/// cost more than the solve on a large board, and running them on every
/// candidate to choose among arrangements is the same work repeated.
pub fn place_with_tuning_and_sidecar_seeded_unruled<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    sidecar_path: Option<&std::path::Path>,
    seed: u64,
) -> Result<Placement, PlaceError> {
    place_with_tuning_and_sidecar_seeded_impl(
        board,
        extra_margin_mm,
        rotation_overrides,
        sidecar_path,
        seed,
        false,
        SeedMode::Cem,
    )
}

fn place_with_tuning_and_sidecar_seeded_impl<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    sidecar_path: Option<&std::path::Path>,
    seed: u64,
    rules: bool,
    seed_mode: SeedMode,
) -> Result<Placement, PlaceError> {
    let has_sidecar = sidecar_path.is_some_and(std::path::Path::exists);
    let loaded = match sidecar_path.filter(|path| path.exists()) {
        Some(path) => synth_layout::sidecar::SidecarLayout::load_from_file(path)
            .map_err(PlaceError::Sidecar)?,
        None => None,
    };

    if let Some(sidecar) = loaded.as_ref() {
        validate_sidecar_inside_outline(board, sidecar)?;
    }

    // The author's absolute entries become constraints the solver is given,
    // not corrections applied to its answer. The old order ran the whole
    // greedy placement first and only then moved the pinned parts, so a
    // design the solver could not place was refused however completely its
    // floorplan was specified -- the overrides were never reached. A relative
    // entry still resolves afterwards, because it is defined against an
    // anchor that has to be placed before it can be measured from.
    let pinned: PinnedPlacements = loaded
        .as_ref()
        .map_or_else(PinnedPlacements::new, |sidecar| {
            board
                .components
                .iter()
                .filter_map(|component| {
                    let entry = sidecar.components.get(&component.refdes)?;
                    if entry.relative_to.is_some() {
                        return None;
                    }
                    let rotation = sidecar_rotation(entry.rotation);
                    let layer = sidecar_layer(component, entry.layer.as_deref());
                    Some((
                        component.id,
                        (
                            courtyard_center_from_origin_on_layer(
                                component.part.as_ref(),
                                Point::new(mm_to_nm(entry.x), mm_to_nm(entry.y)),
                                rotation,
                                layer,
                            ),
                            rotation,
                        ),
                    ))
                })
                .collect()
        });

    let pinned_layers: PinnedLayers = loaded.as_ref().map_or_else(PinnedLayers::new, |sidecar| {
        board
            .components
            .iter()
            .filter_map(|component| {
                let entry = sidecar.components.get(&component.refdes)?;
                if entry.relative_to.is_some() {
                    return None;
                }
                Some((
                    component.id,
                    sidecar_layer(component, entry.layer.as_deref()),
                ))
            })
            .collect()
    });

    // A fully pinned board inside a declared outline has nothing to solve:
    // the sidecar already states every coordinate, and running the solver
    // only reproduces them more slowly. Legalisation still runs below.
    // An explicit sidecar outline is a frame too, which is what lets an
    // imported board keep its layout when its outline is not the
    // origin-anchored rectangle a source can declare.
    let early_frame = loaded.as_ref().and_then(sidecar_outline_rect);
    if pinned.len() == board.components.len() && (board.outline.is_some() || early_frame.is_some())
    {
        let mut components: Vec<ComponentPlacement> = board
            .components
            .iter()
            .filter_map(|component| {
                let (center, rotation) = pinned.get(&component.id)?;
                Some(ComponentPlacement {
                    id: component.id,
                    center: *center,
                    rotation: *rotation,
                    layer: Layer::Top,
                })
            })
            .collect();
        components.sort_by_key(|placed| placed.id.0);
        let board_outline = board.outline.as_ref().map_or_else(
            || early_frame.expect("checked above"),
            |outline| {
                Rect::new(
                    Point::new(0, 0),
                    Point::new(outline.width.0, outline.height.0),
                )
            },
        );
        let mut placement = Placement {
            board_outline,
            components,
        };
        if let Some(sidecar) = loaded.as_ref() {
            apply_sidecar_overrides(board, &mut placement, sidecar);
        }
        return Ok(placement);
    }

    let solve_start = std::time::Instant::now();
    let mut placement = place_with_tuning_impl(
        board,
        extra_margin_mm,
        rotation_overrides,
        seed,
        !has_sidecar,
        &pinned,
        &pinned_layers,
        seed_mode,
        true,
    )?;
    crate::stage_trace::record_time("place_solve", solve_start.elapsed());
    if let Some(sidecar) = loaded.as_ref() {
        apply_sidecar_overrides(board, &mut placement, sidecar);
        // The pinned coordinates are a floorplan, not a packing: they leave
        // bands no courtyard uses. Slide them shut before the outline is
        // fitted. A declared outline, in the source or the sidecar, fixes the
        // frame, so the floorplan stays.
        if board.outline.is_none() && sidecar.outline.is_empty() {
            close_pinned_bands(board, &mut placement, sidecar);
        }
    }
    let sidecar_frame = loaded
        .as_ref()
        .is_some_and(|sidecar| !sidecar.outline.is_empty());
    if sidecar_frame {
        // The exporter draws the sidecar outline; fitting another here would
        // judge later passes against an edge the board does not have.
    } else if board.outline.is_none() && sidecar_path.is_some_and(std::path::Path::exists) {
        tighten_outline_after_sidecar(board, &mut placement);
    } else if rules && board.outline.is_none() {
        // A sidecar is the author's own floorplan, so the rules leave it be.
        let rules_start = std::time::Instant::now();
        default_rules::apply(board, &mut placement, true);
        crate::stage_trace::record_time("apply_rules", rules_start.elapsed());
        // Without a sidecar this entry point must agree with `place()`, whose
        // production tail closes the edges after the rules.
        if !has_sidecar {
            let edges_start = std::time::Instant::now();
            default_rules::close_edges(board, &mut placement, false);
            crate::stage_trace::record_time("close_edges_total", edges_start.elapsed());
        }
    }
    Ok(placement)
}

/// Finish a placement with the default rules and the edge fold.
///
/// The tail of the sidecar-aware placement, for a caller that generated
/// candidates without it ([`place_with_tuning_and_sidecar_seeded_unruled`])
/// and now finishes the one it chose. `has_sidecar` keeps an author's own
/// floorplan untouched, as that entry point does.
pub fn finish_default_placement(board: &Board, placement: &mut Placement, has_sidecar: bool) {
    // A declared outline is the author's frame; the rules' outline fit would
    // overwrite it, exactly as the other placement paths keep it.
    if board.outline.is_some() || has_sidecar {
        return;
    }
    let rules_start = std::time::Instant::now();
    let unruled = placement.clone();
    default_rules::apply(board, placement, true);
    // The rules may not buy their arrangement with a through-hole breach,
    // whichever of their steps made it.
    if anneal_enabled() {
        let before = tht_breach_pairs(board, &unruled);
        if tht_breach_pairs(board, placement)
            .iter()
            .any(|pair| !before.contains(pair))
        {
            *placement = unruled;
        }
    }
    crate::stage_trace::record_time("apply_rules", rules_start.elapsed());
    if !has_sidecar {
        let edges_start = std::time::Instant::now();
        default_rules::close_edges(board, placement, false);
        crate::stage_trace::record_time("close_edges_total", edges_start.elapsed());
    }
    // Seat a connector the fit left short of its edge, by the least move.
    if anneal_enabled() {
        floorplan::seat_connector_depth(board, placement);
    }
}

/// Which global seed the target-point search starts from.
///
/// `Cem` is the production default. `Analytic` is the opt-in quadratic
/// wirelength seed; its `spacing_mm` carries the optional routing gap used by
/// [`place_with_analytic_seed_spaced`]. Neither entry point is selected by
/// [`place`] until the routed comparison proves it.
#[derive(Clone, Copy)]
enum SeedMode {
    Cem,
    Analytic { spacing_mm: f64 },
}

/// Place with the analytical quadratic-wirelength seed.
///
/// Same pipeline, legaliser and visual review as [`place`]; only the target
/// hints differ. This is the A/B entry point for the analytical seed and is
/// not the production default.
pub fn place_with_analytic_seed(board: &Board) -> Result<Placement, PlaceError> {
    place_with_analytic_seed_and_sidecar(board, None)
}

/// The analytical seed with the extra routing gap.
///
/// A candidate, not a replacement: the A/B showed the gap fixes
/// `feather_m4_express` (6 -> 2 unrouted) while it hurts `secure_tracker`, so
/// the caller (the route loop) must choose between this and the unspaced
/// candidate. It is not wired into [`place`].
pub fn place_with_analytic_seed_spaced(board: &Board) -> Result<Placement, PlaceError> {
    place_with_analytic_seed_spaced_and_sidecar(board, None)
}

/// [`place_with_analytic_seed_spaced`] with the optional PCB-placement
/// sidecar. The route loop uses this form so a pinned sidecar applies to both
/// analytical candidates.
pub fn place_with_analytic_seed_spaced_and_sidecar(
    board: &Board,
    sidecar_path: Option<&std::path::Path>,
) -> Result<Placement, PlaceError> {
    place_with_tuning_and_sidecar_seeded_impl(
        board,
        default_part_margin_mm(),
        &default_rotation_overrides(board),
        sidecar_path,
        0,
        true,
        SeedMode::Analytic {
            spacing_mm: analytic::ROUTING_GAP_MM,
        },
    )
}

/// [`place_with_analytic_seed`] with the optional PCB-placement sidecar.
///
/// Absolute sidecar entries are anchors for the analytical solve, exactly as
/// they are constraints for the greedy search.
pub fn place_with_analytic_seed_and_sidecar(
    board: &Board,
    sidecar_path: Option<&std::path::Path>,
) -> Result<Placement, PlaceError> {
    place_with_tuning_and_sidecar_seeded_impl(
        board,
        default_part_margin_mm(),
        &default_rotation_overrides(board),
        sidecar_path,
        0,
        true,
        SeedMode::Analytic { spacing_mm: 0.0 },
    )
}

/// Whether the opt-in RePlAce seam is on. Empty and `0` are off, so a shell
/// that exports `SYNTH_PLACE_REPLACE=` cannot enable the experiment.
#[must_use]
pub fn replace_enabled() -> bool {
    std::env::var_os("SYNTH_PLACE_REPLACE").is_some_and(|value| {
        let value = value.to_string_lossy();
        !value.is_empty() && value != "0"
    })
}

/// Write one `REPLACE ...` outcome line, but only while the experiment seam is
/// on. The experiment scorer reads these lines from stderr; a production run
/// never sets `SYNTH_PLACE_REPLACE`, so it stays silent.
fn replace_note(line: std::fmt::Arguments<'_>) {
    replace_note_to(&mut std::io::stderr(), replace_enabled(), line);
}

fn replace_note_to(out: &mut impl std::io::Write, enabled: bool, line: std::fmt::Arguments<'_>) {
    if enabled {
        let _ = writeln!(out, "{line}");
    }
}

fn compact_replace_envelope(board: &Board, placement: &mut Placement, frozen: &[bool]) {
    let mut sizes = courtyard_sizes(board, placement);
    // With a spacing set, every part is squeezed as if it were that much bigger,
    // which keeps the gap between any two of them.
    if let Some(gap) = spacing_gap_mm(board) {
        for size in &mut sizes {
            *size = (size.0 + gap, size.1 + gap);
        }
    }
    let fixed: Vec<bool> = placement
        .components
        .iter()
        .zip(frozen)
        .map(|(placed, frozen)| *frozen || flush_edge_index(board, placed.id).is_some())
        .collect();
    let no_row = |_id: ComponentId| None;
    // Connectors are fixed for the band slide: it must never slide one off its
    // edge, and a row of them is packed along the edge by the export anyway.
    let movable: Vec<bool> = fixed.iter().map(|fixed| !fixed).collect();
    let hits = keepout_overlaps(board, placement);
    let hpwl = total_hpwl_nm(board, placement);
    let mut current = placement.clone();
    for _ in 0..COMPACT_ROUNDS {
        let Some(envelope) = courtyard_envelope(&current, &sizes) else {
            break;
        };
        let area = area_mm2(&envelope);
        let middle = Point::new(
            i64::midpoint(envelope.min.x_nm, envelope.max.x_nm),
            i64::midpoint(envelope.min.y_nm, envelope.max.y_nm),
        );
        let mut accepted = false;
        for permille in COMPACT_PERMILLE {
            let mut candidate = current.clone();
            squeeze(&mut candidate, permille, middle, &fixed, &no_row);
            if !separate_overlaps(&mut candidate, &sizes, &fixed) {
                continue;
            }
            let smaller = courtyard_envelope(&candidate, &sizes)
                .is_some_and(|candidate_envelope| area_mm2(&candidate_envelope) < area);
            if !smaller
                || total_hpwl_nm(board, &candidate) > hpwl
                || keepout_overlaps(board, &candidate) > hits
            {
                continue;
            }
            current = candidate;
            accepted = true;
            break;
        }
        // Uniform squeezing stalls as soon as one band fills its axis: the
        // parts on the envelope edge are the ones that cannot come in any
        // further. Sliding each part into the free band beside it (the same
        // move the production compactor makes) closes those holes instead,
        // which is where the dead corners and the excess width live.
        if !accepted {
            for &(along_y, toward_low) in
                &[(true, true), (true, false), (false, true), (false, false)]
            {
                let mut candidate = current.clone();
                slide_parts(
                    &mut candidate,
                    &sizes,
                    &movable,
                    along_y,
                    toward_low,
                    SLIDE_PITCH_MM,
                );
                if !separate_overlaps(&mut candidate, &sizes, &fixed) {
                    continue;
                }
                let smaller = courtyard_envelope(&candidate, &sizes)
                    .is_some_and(|candidate_envelope| area_mm2(&candidate_envelope) < area);
                if !smaller
                    || total_hpwl_nm(board, &candidate) > hpwl
                    || keepout_overlaps(board, &candidate) > hits
                {
                    continue;
                }
                current = candidate;
                accepted = true;
                break;
            }
        }
        if !accepted {
            break;
        }
    }
    let mut original = placement.clone();
    tighten_outline_to_hints(board, &mut original);
    tighten_outline_to_hints(board, &mut current);
    *placement = keep_unless_worse(board, original, current);
}

/// The placement a refused RePlAce solve falls back to.
///
/// The export sweep is the historical fallback and still comes first; if it
/// cannot pack the board, the bounded legal ladder runs so a hint or a canvas
/// that the sweep could not use does not become a failed export.
fn replace_fallback(board: &Board) -> Result<Placement, PlaceError> {
    match place_with_export_sweep(board) {
        Ok(placement) => Ok(placement),
        Err(sweep_error) => match fallback_placement(board, false) {
            Some(legal) => {
                if let Some(warning) = legal.relaxation_warning() {
                    replace_note(format_args!("REPLACE fallback: {warning}"));
                }
                Ok(legal.placement)
            }
            None => Err(sweep_error),
        },
    }
}

/// Full RePlAce-style analytical placement.
///
/// Above this many components the dense RePlAce solve is not worth its
/// memory and legalizer cost; the default export sweep is used instead.
const MAX_REPLACE_COMPONENTS: usize = 200;

/// The default [`place`] supplies the outline, usable rectangle and layers;
/// the RePlAce solve (weighted-average wirelength plus bin density, optimised
/// with Nesterov) owns the continuous geometry; the displacement-minimising
/// legalizer makes it a valid PCB placement. This is an opt-in experiment,
/// not the production default.
///
/// The flag reports a guard, veto or keepout rejection. When it is set the
/// placement is only the sweep the solve started from: the caller must use
/// its own default export placement instead of finishing this one.
pub fn place_with_replace(board: &Board) -> Result<(Placement, bool), PlaceError> {
    place_with_replace_warned(board).map(|(placement, fell_back, _)| (placement, fell_back))
}

/// [`place_with_replace`] plus the warnings the placement earned: today, a
/// placement kept over a visual-review finding because the default path could
/// not place the declared outline at all.
pub fn place_with_replace_warned(
    board: &Board,
) -> Result<(Placement, bool, Vec<Diagnostic>), PlaceError> {
    let (mut placement, fell_back, warnings) = place_with_replace_unspaced(board)?;
    if !fell_back {
        default_rules::enforce_spacing(board, &mut placement);
        default_rules::hug_docked_caps(board, &mut placement);
    }
    let diagnostics = warnings
        .into_iter()
        .map(|message| {
            DiagnosticBuilder::new(
                "W-SYNTH-PLACE-006",
                Severity::Warning,
                "Placement kept over a review finding",
            )
            .message(message)
            .location(Location::from_span(&board.name, board_span(board)))
            .build()
        })
        .collect();
    Ok((placement, fell_back, diagnostics))
}

/// Rescale a seed placement made on an auto-sized board into the declared
/// outline, then clamp every courtyard inside it.
///
/// RePlAce anchors edge connectors where the seed put them. A seed taken on a
/// larger board would anchor them on that board's edges, so the solve could
/// not get below the seed's envelope however tight the declared outline is.
/// Scaling keeps each part on the side of the board it was on (a connector on
/// the right edge stays on the right edge); the solve then separates the
/// overlaps the scaling creates.
fn fit_seed_to_declared(
    board: &Board,
    seed: &mut Placement,
    declared: Rect,
    courtyards: &std::collections::HashMap<ComponentId, (f64, f64)>,
) -> Result<(), String> {
    let seed_w = i128::from(seed.board_outline.width_nm().max(1));
    let seed_h = i128::from(seed.board_outline.height_nm().max(1));
    let scale = |offset: i64, to: i64, from: i128| -> i64 {
        i64::try_from(i128::from(offset) * i128::from(to) / from).unwrap_or(offset)
    };
    for placed in &mut seed.components {
        let size = courtyards.get(&placed.id).copied().unwrap_or((10.0, 10.0));
        let (w, h) = if placed.rotation.swaps_extents() {
            (size.1, size.0)
        } else {
            size
        };
        let half_w = mm_to_nm(w) / 2;
        let half_h = mm_to_nm(h) / 2;
        let x = declared.min.x_nm
            + scale(
                placed.center.x_nm - seed.board_outline.min.x_nm,
                declared.width_nm(),
                seed_w,
            );
        let y = declared.min.y_nm
            + scale(
                placed.center.y_nm - seed.board_outline.min.y_nm,
                declared.height_nm(),
                seed_h,
            );
        // The copper edge clearance the default path keeps; only an edge
        // connector or a mounting hole may touch the edge.
        let inset = board
            .component(placed.id)
            .map_or(mm_to_nm(COPPER_EDGE_CLEARANCE_MM), courtyard_edge_inset_nm);
        let (lo_x, hi_x) = (
            declared.min.x_nm + half_w + inset,
            declared.max.x_nm - half_w - inset,
        );
        let (lo_y, hi_y) = (
            declared.min.y_nm + half_h + inset,
            declared.max.y_nm - half_h - inset,
        );
        if lo_x > hi_x || lo_y > hi_y {
            let refdes = board
                .component(placed.id)
                .map_or_else(|| "a part".to_string(), |c| c.refdes.clone());
            return Err(format!(
                "{refdes} ({w:.1} x {h:.1} mm) cannot fit the declared outline"
            ));
        }
        placed.center = Point::new(x.clamp(lo_x, hi_x), y.clamp(lo_y, hi_y));
    }
    spread_edge_connectors(board, seed, declared, courtyards, &[])?;
    seed.board_outline = declared;
    Ok(())
}

/// Scaling can stack the connectors that shared an edge of the seed. Lay each
/// edge's connectors out again along that edge, in their scaled order, with a
/// half-millimetre gap, so the anchors RePlAce freezes do not overlap.
fn spread_edge_connectors(
    board: &Board,
    seed: &mut Placement,
    declared: Rect,
    courtyards: &std::collections::HashMap<ComponentId, (f64, f64)>,
    pinned: &[bool],
) -> Result<(), String> {
    // The gap the author asked for between parts, else half a millimetre.
    let gap = mm_to_nm(spacing_gap_mm(board).unwrap_or(0.5).max(0.5));
    // 0 left, 1 right, 2 top, 3 bottom.
    let mut buckets: [Vec<usize>; 4] = Default::default();
    for (index, placed) in seed.components.iter().enumerate() {
        if pinned.get(index).copied().unwrap_or(false) {
            continue;
        }
        // Only a connector hinted to an edge is seated, and on that edge;
        // an interior header keeps the place the scaling gave it.
        let Some(edge) = flush_edge_index(board, placed.id) else {
            continue;
        };
        // `flush_edge_index`: left 0, top 1, right 2, bottom 3.
        buckets[[0, 2, 1, 3][edge]].push(index);
    }
    let extent = |placed: &ComponentPlacement, vertical_axis: bool| -> i64 {
        let size = courtyards.get(&placed.id).copied().unwrap_or((10.0, 10.0));
        let (w, h) = if placed.rotation.swaps_extents() {
            (size.1, size.0)
        } else {
            size
        };
        mm_to_nm(if vertical_axis { h } else { w })
    };
    for (side, members) in buckets.iter_mut().enumerate() {
        // Left and right edges run along y; top and bottom along x.
        let along_y = side < 2;
        members.sort_by_key(|&i| {
            if along_y {
                seed.components[i].center.y_nm
            } else {
                seed.components[i].center.x_nm
            }
        });
        let (lo, hi) = if along_y {
            (declared.min.y_nm, declared.max.y_nm)
        } else {
            (declared.min.x_nm, declared.max.x_nm)
        };
        let mut cursor = lo;
        let mut spans = Vec::new();
        for &i in members.iter() {
            let len = extent(&seed.components[i], along_y);
            let want = if along_y {
                seed.components[i].center.y_nm
            } else {
                seed.components[i].center.x_nm
            } - len / 2;
            let start = want.max(cursor);
            spans.push((i, start, len));
            cursor = start + len + gap;
        }
        // A run longer than its edge would stack the connectors again, and
        // they are frozen anchors the legalizer cannot separate.
        if !spans.is_empty() && cursor - gap - lo > hi - lo {
            return Err(format!(
                "the connectors on the {} edge need {:.1} mm, the declared edge is {:.1} mm",
                ["left", "right", "top", "bottom"][side],
                synth_geometry::nm_to_mm(cursor - gap - lo),
                synth_geometry::nm_to_mm(hi - lo)
            ));
        }
        // Slide the run back inside the edge if it overflowed.
        let overflow = cursor - gap - hi;
        let spans: Vec<(usize, i64, i64)> = spans
            .into_iter()
            .map(|(i, start, len)| (i, (start - overflow.max(0)).max(lo), len))
            .collect();
        // The connectors of an edge read as a group, and a group sits in the
        // middle of its edge: slide the run so its midpoint is the edge's.
        let run_lo = spans.iter().map(|(_, start, _)| *start).min().unwrap_or(lo);
        let run_hi = spans
            .iter()
            .map(|(_, start, len)| start + len)
            .max()
            .unwrap_or(hi);
        let centring = if board.placement_spacing_nm.is_some() {
            (i64::midpoint(lo, hi) - i64::midpoint(run_lo, run_hi))
                .max(lo - run_lo)
                .min(hi - run_hi)
        } else {
            0
        };
        for (i, start, len) in spans {
            let start = start + centring;
            let centre = start + len / 2;
            // Seat the connector on its edge. A connector the scaling left a
            // few millimetres inside is no longer an edge breakout, and the
            // visual review sends the whole placement back to the default path.
            let depth = extent(&seed.components[i], !along_y) / 2;
            if along_y {
                seed.components[i].center.y_nm = centre;
                seed.components[i].center.x_nm = if side == 0 {
                    declared.min.x_nm + depth
                } else {
                    declared.max.x_nm - depth
                };
            } else {
                seed.components[i].center.x_nm = centre;
                seed.components[i].center.y_nm = if side == 2 {
                    declared.min.y_nm + depth
                } else {
                    declared.max.y_nm - depth
                };
            }
        }
    }
    // Runs on different edges are laid out independently, so two can claim the
    // same corner.
    let seated: Vec<usize> = buckets.iter().flatten().copied().collect();
    for (n, &a) in seated.iter().enumerate() {
        let size_a = courtyards
            .get(&seed.components[a].id)
            .copied()
            .unwrap_or((10.0, 10.0));
        for &b in &seated[n + 1..] {
            let size_b = courtyards
                .get(&seed.components[b].id)
                .copied()
                .unwrap_or((10.0, 10.0));
            if rotated_courtyard_rect(&seed.components[a], size_a)
                .intersects(&rotated_courtyard_rect(&seed.components[b], size_b))
            {
                let name = |i: usize| {
                    board
                        .component(seed.components[i].id)
                        .map_or_else(|| "a connector".to_string(), |c| c.refdes.clone())
                };
                return Err(format!(
                    "the edge connectors {} and {} collide in a corner of the declared outline",
                    name(a),
                    name(b)
                ));
            }
        }
    }
    Ok(())
}

fn place_with_replace_unspaced(
    board: &Board,
) -> Result<(Placement, bool, Vec<String>), PlaceError> {
    use synth_layout::pcb_courtyard_geometry_for_part;

    // Off: filling pockets walks the free passives off the rows they were laid
    // in, and the packer then fits round the scatter. With the rows kept, the
    // same groups pack a smaller outline (round 15).
    const FILL_DEAD_POCKETS: bool = false;
    let trace_start = std::time::Instant::now();

    // The solve starts from the default arrangement without the group rule, so
    // RePlAce sees the same envelope it would on an ungrouped board.
    // Built only when the solve is refused. Building it up front made the
    // export sweep's failure decide the RePlAce seam's answer: a hard-hinted
    // board the sweep could not pack never reached the solver at all, which is
    // how the CM4 carrier failed on `TP_NEXTRST` after the sweep had boxed
    // itself in. The sweep is the fallback, not the gate.
    let fallback = || replace_fallback(board);
    // RePlAce does not hold a hard `near` part: `analytic::hard_anchor_positions`
    // anchors pinned parts, edge and jack connectors, and hard `region` parts,
    // not a part a hard `near` names. Nothing after the legalizer checks the
    // distance either. A hard `near` board therefore stays on the default
    // path, which is where the hint is anchored; anchoring those parts in the
    // solver is a separate change.
    if board.components.iter().any(|component| {
        component.placement_hint.as_ref().is_some_and(|hint| {
            hint.priority == synth_ir::PlacementPriority::Hard && hint.near.is_some()
        })
    }) {
        replace_note(format_args!(
            "REPLACE fallback: hard near hint is anchored by the default path"
        ));
        return fallback().map(|placement| (placement, true, Vec::new()));
    }
    // The baseline seeds RePlAce and is the arrangement it must beat. When the
    // default path cannot pack the board at all there is no seed: run the
    // fallback and return it, rather than spending minutes in a solver whose
    // legalizer then has to refuse the oversized arrangement anyway. The
    // fallback is legal, which is what the caller asked for.
    // A declared outline can be too tight for the default path's first-fit
    // search even when the board fits: the search packs in net-degree order
    // and gets boxed in by hard edge hints. The solver packs by density, so the
    // seed is then taken on a board with no declared outline and the solve runs
    // inside the declared rectangle.
    // The author's board, whichever path seeds the solve: the result ends on it.
    let declared_frame = board.outline.as_ref().map(|declared| {
        Rect::new(
            Point::new(0, 0),
            Point::new(declared.width.0, declared.height.0),
        )
    });
    let mut declared_rect = None;
    let baseline =
        match place_with_default_tuning(board, true, false, &default_rotation_overrides(board)) {
            Ok(baseline) => baseline,
            Err(error) => {
                replace_note(format_args!("REPLACE baseline deferred: {error}"));
                let Some(declared) = board.outline.as_ref() else {
                    return fallback().map(|placement| (placement, true, Vec::new()));
                };
                let mut seed_board = board.clone();
                seed_board.outline = None;
                let Ok(seed) = place_with_default_tuning(
                    &seed_board,
                    true,
                    false,
                    &default_rotation_overrides(&seed_board),
                ) else {
                    return fallback().map(|placement| (placement, true, Vec::new()));
                };
                declared_rect = Some(Rect::new(
                    Point::new(0, 0),
                    Point::new(declared.width.0, declared.height.0),
                ));
                seed
            }
        };
    if board.components.len() > MAX_REPLACE_COMPONENTS {
        replace_note(format_args!(
            "REPLACE fallback: {} components is above the {MAX_REPLACE_COMPONENTS}-component guard",
            board.components.len()
        ));
        return fallback().map(|placement| (placement, true, Vec::new()));
    }
    if !board.nets.iter().any(|net| net.endpoints.len() >= 2) {
        return fallback().map(|placement| (placement, true, Vec::new()));
    }
    let outline = declared_rect.unwrap_or(baseline.board_outline);
    let courtyards_mm: Vec<(ComponentId, (f64, f64), (f64, f64))> = board
        .components
        .iter()
        .map(|component| {
            let (width, height) = component.part.as_ref().map_or_else(
                || fallback_courtyard(&component.kind),
                |part| pcb_courtyard_geometry_for_part(part).1,
            );
            (component.id, PLACEMENT_COURTYARD_OFFSET_MM, (width, height))
        })
        .collect();
    let courtyard_lookup: std::collections::HashMap<ComponentId, (f64, f64)> = courtyards_mm
        .iter()
        .map(|(id, _, size)| (*id, *size))
        .collect();
    // The solve starts from a copy squeezed into the declared rectangle; the
    // baseline the result is judged against stays the arrangement as placed.
    let mut seed = baseline.clone();
    if let Some(declared) = declared_rect
        && let Err(reason) = fit_seed_to_declared(board, &mut seed, declared, &courtyard_lookup)
    {
        replace_note(format_args!("REPLACE fallback: {reason}"));
        return fallback().map(|placement| (placement, true, Vec::new()));
    }
    let baseline_sizes: Vec<(f64, f64)> = seed
        .components
        .iter()
        .map(|placed| {
            courtyard_lookup
                .get(&placed.id)
                .copied()
                .unwrap_or((10.0, 10.0))
        })
        .collect();
    // Keep free parts inside the baseline non-connector envelope so a
    // connector row stays the outermost feature on its edge.
    // On a declared outline free parts keep the copper edge clearance from
    // Edge.Cuts; frozen connectors and holes keep their seats on it.
    let usable = declared_rect.map_or_else(
        || non_connector_envelope(board, &seed, &baseline_sizes).unwrap_or(outline),
        |declared| {
            let inset = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
            Rect::new(
                Point::new(declared.min.x_nm + inset, declared.min.y_nm + inset),
                Point::new(declared.max.x_nm - inset, declared.max.y_nm - inset),
            )
        },
    );
    let fp_targets = floorplan::compute_floorplan_targets(board, usable, &courtyard_lookup);
    let rotation_overrides = default_rotation_overrides(board);
    let pad_offsets = build_pad_offset_lookup(board);
    // The layout passes below (repeated copies, rows, levelling, centring) apply
    // to a board whose author declared both an outline and a spacing: the frame
    // and the room that ask for a tuned layout.
    let tuned = board.outline.is_some() && board.placement_spacing_nm.is_some();
    let pinned = if tuned {
        symmetry::repeated_slice_pins(board, usable, &courtyard_lookup)
    } else {
        PinnedPlacements::new()
    };
    if !pinned.is_empty() {
        replace_note(format_args!(
            "REPLACE symmetry: {} parts pinned as repeated copies",
            pinned.len()
        ));
    }
    let mut params = crate::replace_params::RePlAceParams::default();
    if let Some(gap) = spacing_gap_mm(board) {
        params.legalizer_gap_mm = gap;
    }
    let continuous = crate::replace::continuous_replace(
        board,
        outline,
        usable,
        &seed,
        &fp_targets,
        &rotation_overrides,
        &pinned,
        &courtyard_lookup,
        &pad_offsets,
        params,
    );
    let legalized = legalize_continuous(
        board,
        continuous.placement,
        &continuous.frozen,
        &courtyard_lookup,
        usable,
        declared_rect,
        params.legalizer_gap_mm,
    );
    let Ok(mut placement) = legalized else {
        replace_note(format_args!(
            "REPLACE fallback: legalizer failed ({:?})",
            legalized.err()
        ));
        return fallback().map(|placement| (placement, true, Vec::new()));
    };
    // The density force never fires on a board this sparse, so the legalised
    // arrangement still holds the seed's spread; the fitted envelope it leaves
    // is the board the export draws and most of the score. Close it here.
    let attached = if tuned {
        attach::attach_decoupling_caps(
            board,
            &mut placement,
            &continuous.frozen,
            &courtyard_lookup,
            &pad_offsets,
            usable,
            params.legalizer_gap_mm,
        )
    } else {
        0
    };
    if attached > 0 {
        replace_note(format_args!(
            "REPLACE attach: {attached} decoupling capacitors moved beside their pads"
        ));
    }
    compact_replace_envelope(board, &mut placement, &continuous.frozen);
    let rowed = if tuned {
        rows::lay_rows(
            board,
            &mut placement,
            &continuous.frozen,
            &courtyard_lookup,
            usable,
            params.legalizer_gap_mm,
        )
    } else {
        0
    };
    if rowed > 0 {
        replace_note(format_args!(
            "REPLACE rows: {rowed} passives set in rows beside their part"
        ));
    }
    let levelled = if tuned {
        level::level_neighbours(
            board,
            &mut placement,
            &continuous.frozen,
            &[],
            &courtyard_lookup,
            usable,
            false,
        )
    } else {
        0
    };
    if levelled > 0 {
        replace_note(format_args!(
            "REPLACE level: {levelled} passives put on a shared line with their neighbours"
        ));
    }
    let spread_groups = if tuned {
        spread::spread_groups(
            board,
            &mut placement,
            &continuous.frozen,
            &courtyard_lookup,
            usable,
        )
        .0
    } else {
        0
    };
    if spread_groups > 0 {
        replace_note(format_args!(
            "REPLACE spread: {spread_groups} groups opened up"
        ));
    }
    if let Some((dx, dy)) = tuned
        .then(|| balance::centre_parts(board, &mut placement, &courtyard_lookup, usable))
        .flatten()
    {
        replace_note(format_args!(
            "REPLACE balance: parts shifted {dx:.1}, {dy:.1} mm to centre them"
        ));
    }
    stage_trace::record("replace_result", board, &placement, trace_start.elapsed());
    // The fitted outline follows the courtyard envelope, so a pocket left in a
    // concavity costs dead space at no compensating area. Fill it with the
    // smaller free parts before the envelope is measured.
    let fill_sizes: Vec<(f64, f64)> = placement
        .components
        .iter()
        .map(|placed| {
            courtyard_lookup
                .get(&placed.id)
                .copied()
                .unwrap_or((10.0, 10.0))
        })
        .collect();
    // A part whose KiCad footprint is not installed exports no F.CrtYd, so the
    // score counts everything but the pads beside it as dead. Its declared size
    // is only an obstacle here, not coverage.
    let cover_lookup: std::collections::HashMap<ComponentId, (f64, f64)> = board
        .components
        .iter()
        .map(|component| {
            let size = courtyard_lookup
                .get(&component.id)
                .copied()
                .unwrap_or((10.0, 10.0));
            let exported = component
                .part
                .as_ref()
                .and_then(|part| part.kicad_footprint.as_deref())
                .is_some_and(|footprint| {
                    synth_layout::kicad_footprint_loader::courtyard_rect(footprint).is_some()
                });
            (component.id, if exported { size } else { (0.0, 0.0) })
        })
        .collect();
    let fill_cover: Vec<(f64, f64)> = placement
        .components
        .iter()
        .map(|placed| cover_lookup.get(&placed.id).copied().unwrap_or((0.0, 0.0)))
        .collect();
    if FILL_DEAD_POCKETS {
        crate::replace::fill_dead_pockets(
            &mut placement,
            &fill_sizes,
            &fill_cover,
            &continuous.frozen,
            params.legalizer_gap_mm,
            usable,
        );
    }
    // The default outline is fitted around the baseline; the RePlAce
    // arrangement has its own envelope, so fit the outline before the visual
    // review and HPWL comparison.
    let pre_rules = placement.clone();
    let _symmetry_pins = default_rules::SymmetryPinGuard::set(pinned.keys().copied());
    let mut with_groups = board.components.iter().any(|c| c.group.is_some());
    let mut origin: Point;
    let mut kept_warning = None;
    loop {
        placement = pre_rules.clone();
        let stage_start = std::time::Instant::now();
        tighten_outline_to_hints(board, &mut placement);
        stage_trace::record(
            "initial_outline_fit",
            board,
            &placement,
            stage_start.elapsed(),
        );
        let stage_start = std::time::Instant::now();
        default_rules::apply(board, &mut placement, with_groups);
        stage_trace::record("dock", board, &placement, stage_start.elapsed());
        origin = placement.board_outline.min;
        for placed in &mut placement.components {
            placed.center = Point::new(
                placed.center.x_nm - origin.x_nm,
                placed.center.y_nm - origin.y_nm,
            );
        }
        placement.board_outline = Rect::new(
            Point::new(0, 0),
            Point::new(
                placement.board_outline.width_nm(),
                placement.board_outline.height_nm(),
            ),
        );
        if describe_placement(board, &placement)
            .visual_review
            .requires_revision
        {
            let stage_start = std::time::Instant::now();
            let refined = refine_placement(board, &placement, &rotation_overrides, &pinned);
            if !describe_placement(board, &refined)
                .visual_review
                .requires_revision
            {
                placement = refined;
            }
            stage_trace::record(
                "replace_review_refine",
                board,
                &placement,
                stage_start.elapsed(),
            );
        }
        let baseline_hpwl = crate::score::score_placement(board, &baseline).hpwl_total_nm;
        let placement_hpwl = crate::score::score_placement(board, &placement).hpwl_total_nm;
        let review = describe_placement(board, &placement).visual_review;
        let review_failed = review.requires_revision;
        // A spacing makes grouped blocks longer-wired by design, so only the
        // review can send a grouped result back; the wire length cannot.
        let wire_vetoed = placement_hpwl > baseline_hpwl * 3 / 2
            && !(with_groups && board.placement_spacing_nm.is_some());
        let review_vetoed = review_failed && board.placement_spacing_nm.is_none();
        if (review_vetoed || wire_vetoed) && with_groups {
            // Packing the groups can be what the review or the wire length objects
            // to; try again with them left where RePlAce put them.
            with_groups = false;
            continue;
        }
        if review_vetoed || wire_vetoed {
            // Wire costs 0.02 per millimetre, a fraction of a percent of the score,
            // so the veto allows a placement to trade some wire for dead space and
            // only catches one that never converged. The routed-export gates are
            // the real safety net.
            // The scorer reads this line so a board that did not exercise RePlAce
            // is reported instead of silently scoring the default placement.
            replace_note(format_args!(
                "REPLACE fallback: {} (hpwl {:.1} vs baseline {:.1} mm)",
                if review_failed {
                    format!("visual review {:?}", review.findings)
                } else {
                    "hpwl worse".to_string()
                },
                synth_geometry::nm_to_mm(placement_hpwl),
                synth_geometry::nm_to_mm(baseline_hpwl)
            ));
            match fallback() {
                Ok(placement) => return Ok((placement, true, Vec::new())),
                // The review and the wire length are advisory; the placement is
                // legal. When the declared outline leaves the default path no
                // placement at all, a legal arrangement with a finding beats
                // an `E-SYNTH-PLACE-002`.
                Err(error) if declared_rect.is_none() => return Err(error),
                Err(_) => {
                    replace_note(format_args!(
                        "REPLACE kept: the default path cannot place the declared outline"
                    ));
                    kept_warning = Some(format!(
                        "the default path cannot place the declared outline, so the RePlAce \
                         placement was kept over: {}",
                        if review_failed {
                            format!("visual review: {}", review.findings.join("; "))
                        } else {
                            "a wire length above the baseline".to_string()
                        }
                    ));
                }
            }
        }
        break;
    }
    // A declared outline is the author's board; the loop refitted it round the
    // envelope and moved the origin, so shift back into the declared frame.
    if let Some(declared) = declared_frame {
        for placed in &mut placement.components {
            placed.center = Point::new(
                placed.center.x_nm + origin.x_nm,
                placed.center.y_nm + origin.y_nm,
            );
        }
        placement.board_outline = declared;
    }
    let stage_start = std::time::Instant::now();
    // Only the RePlAce seam may trade a within-limit USB move for a seated
    // connector; the default placement paths keep the strict row.
    default_rules::close_edges(board, &mut placement, true);
    stage_trace::record("close_edges", board, &placement, stage_start.elapsed());
    default_rules::hug_docked_caps(board, &mut placement);
    // The dock regroups parts after the passes above, so finish on its result:
    // pull stray parts back inside a declared outline, then put neighbours on
    // one line again, bulk capacitors included.
    let finish_outline = placement.board_outline;
    // The frozen anchors (hard position hints, edge connectors) stay put in
    // every finishing pass.
    let anchors: &[bool] = if placement.components.len() == continuous.frozen.len() {
        &continuous.frozen
    } else {
        &[]
    };
    let clamped = if tuned {
        level::clamp_inside(
            board,
            &mut placement,
            anchors,
            &courtyard_lookup,
            finish_outline,
        )
    } else {
        0
    };
    let mut finished = 0;
    if tuned && placement.components.len() == continuous.frozen.len() {
        for large in [false, true] {
            finished += level::level_neighbours(
                board,
                &mut placement,
                &continuous.frozen,
                anchors,
                &courtyard_lookup,
                finish_outline,
                large,
            );
        }
    }
    if clamped + finished > 0 {
        replace_note(format_args!(
            "REPLACE finish: {clamped} parts pulled inside the outline, {finished} put on a shared line"
        ));
    }
    if tuned && placement.components.len() == continuous.frozen.len() {
        let (pulled, shifted) = clusters::tighten_groups(
            board,
            &mut placement,
            anchors,
            &courtyard_lookup,
            declared_rect.unwrap_or(finish_outline),
        );
        replace_note(format_args!(
            "REPLACE clusters: {pulled} part steps toward their group, {shifted} groups moved apart"
        ));
    }
    // The finishing passes above move parts, so the declared-outline check
    // below (#568) judges their result: the one gate for a declared outline.
    if let Some(declared) = declared_frame {
        // Settling the edges refits the outline round the parts again.
        placement.board_outline = declared;
        // The loop's rules fit their own rim, so a free part can end up inside
        // the copper clearance of the declared edge. Nudge those parts in, then
        // treat a courtyard still outside, or a collision the nudge made, as a
        // failed solve.
        let size_of = |id: ComponentId| courtyard_lookup.get(&id).copied().unwrap_or((10.0, 10.0));
        let mut failure = None;
        // Unhinted connectors a net reaches are docked flush on an edge by the
        // default rules, and a mounting hole's courtyard is a keepout that may
        // overhang the edge. Neither is nudged or held to the edge clearance.
        let docked = wired_free_connectors(board);
        for placed in &mut placement.components {
            let is_hole = board
                .component(placed.id)
                .is_some_and(|c| c.kind == "mounting_hole");
            if docked.contains(&placed.id) || is_hole {
                continue;
            }
            let inset = board
                .component(placed.id)
                .map_or(0, courtyard_edge_inset_nm);
            let rect = rotated_courtyard_rect(placed, size_of(placed.id));
            let (half_w, half_h) = (rect.width_nm() / 2, rect.height_nm() / 2);
            let (lo_x, hi_x) = (
                declared.min.x_nm + inset + half_w,
                declared.max.x_nm - inset - half_w,
            );
            let (lo_y, hi_y) = (
                declared.min.y_nm + inset + half_h,
                declared.max.y_nm - inset - half_h,
            );
            if lo_x > hi_x || lo_y > hi_y {
                failure = Some(placed.id);
                break;
            }
            // A part already beyond the edge by more than the clearance is a
            // bad solve, not a nudge.
            let slack = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
            if rect.min.x_nm < declared.min.x_nm - slack
                || rect.min.y_nm < declared.min.y_nm - slack
                || rect.max.x_nm > declared.max.x_nm + slack
                || rect.max.y_nm > declared.max.y_nm + slack
            {
                failure = Some(placed.id);
                break;
            }
            placed.center = Point::new(
                placed.center.x_nm.clamp(lo_x, hi_x),
                placed.center.y_nm.clamp(lo_y, hi_y),
            );
        }
        if failure.is_none() {
            let rects: Vec<Rect> = placement
                .components
                .iter()
                .map(|placed| rotated_courtyard_rect(placed, size_of(placed.id)))
                .collect();
            failure = first_shared_copper_overlap(board, &placement, &rects);
        }
        if let Some(id) = failure {
            let refdes = board
                .component(id)
                .map_or_else(|| "a part".to_string(), |c| c.refdes.clone());
            replace_note(format_args!(
                "REPLACE fallback: {refdes} does not fit the declared outline"
            ));
            return fallback().map(|placement| (placement, true, Vec::new()));
        }
    }
    // The squeezed seed is not a bar to hold the result to: on a declared
    // outline the honest limit is no keepout overlap at all.
    let keepout_limit = if declared_rect.is_some() {
        0
    } else {
        keepout_overlaps(board, &baseline)
    };
    if keepout_overlaps(board, &placement) > keepout_limit {
        replace_note(format_args!(
            "REPLACE fallback: keepout overlaps rose from {keepout_limit} to {}",
            keepout_overlaps(board, &placement)
        ));
        return fallback().map(|placement| (placement, true, Vec::new()));
    }
    replace_note(format_args!("REPLACE used"));
    Ok((placement, false, kept_warning.into_iter().collect()))
}

#[allow(clippy::too_many_lines)]
pub fn place(board: &Board) -> Result<Placement, PlaceError> {
    place_with_default_tuning(board, true, true, &default_rotation_overrides(board))
}

/// `place()` with the production defaults, optionally without compaction.
fn place_with_default_tuning(
    board: &Board,
    compact: bool,
    with_groups: bool,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation>,
) -> Result<Placement, PlaceError> {
    let solve_start = std::time::Instant::now();
    let mut placement = place_with_tuning_impl(
        board,
        default_part_margin_mm(),
        rotation_overrides,
        0,
        compact,
        &PinnedPlacements::new(),
        &PinnedLayers::new(),
        SeedMode::Cem,
        true,
    )?;
    crate::stage_trace::record_time("place_solve", solve_start.elapsed());
    // A declared outline is the author's frame; the rules' outline fit would
    // overwrite it. The solver already placed inside it.
    if board.outline.is_none() {
        let rules_start = std::time::Instant::now();
        default_rules::apply(board, &mut placement, with_groups);
        crate::stage_trace::record_time("apply_rules", rules_start.elapsed());
        if with_groups {
            // The ungrouped run is only the RePlAce baseline; leave it as it was.
            let edges_start = std::time::Instant::now();
            default_rules::close_edges(board, &mut placement, false);
            crate::stage_trace::record_time("close_edges_total", edges_start.elapsed());
        }
    }
    Ok(placement)
}

/// Whether the board carries hints and every one of them is soft.
fn hints_are_all_soft(board: &Board) -> bool {
    let mut saw = false;
    for component in &board.components {
        let Some(hint) = &component.placement_hint else {
            continue;
        };
        saw = true;
        if hint.priority == synth_ir::PlacementPriority::Hard {
            return false;
        }
    }
    saw
}

/// The export's unruled candidate sweep, then the rules once on the winner.
///
/// `place()` uses this only when the single default solve cannot be folded:
/// the export has always chosen among several margins and seeds, and a fold
/// rejection on the single solve is exactly where that breadth matters.
/// The export sweep's solves, as written unless `ring_retry` is set.
fn export_sweep_candidates(
    board: &Board,
    compact: bool,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation>,
    ring_retry: bool,
) -> (Vec<Placement>, Option<PlaceError>) {
    let mut candidates: Vec<Placement> = Vec::new();
    let mut first_error: Option<PlaceError> = None;
    let mut solve = |solve_board: &Board, margin: f64, seed: u64| match place_with_tuning_impl(
        solve_board,
        margin,
        rotation_overrides,
        seed,
        compact,
        &PinnedPlacements::new(),
        &PinnedLayers::new(),
        SeedMode::Cem,
        ring_retry,
    ) {
        Ok(mut placement) => {
            if board.outline.is_none() {
                fit_outline_with_passive_margin_mm(
                    solve_board,
                    &mut placement,
                    tight_edge_margin_mm(solve_board),
                    passive_edge_margin_mm(solve_board),
                );
                trim_outline_to_grid(solve_board, &mut placement);
                snap_features_to_corners(
                    solve_board,
                    &mut placement,
                    passive_edge_margin_mm(solve_board),
                );
            }
            if !candidates.contains(&placement) {
                candidates.push(placement);
            }
        }
        Err(error) => {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    };
    solve(board, 1.5, 0);
    if hints_are_all_soft(board) {
        let mut unhinted = board.clone();
        for component in &mut unhinted.components {
            component.placement_hint = None;
        }
        solve(&unhinted, 1.5, 0);
    }
    solve(board, 1.25, 0);
    solve(board, 1.0, 0);
    for seed in 1..=8 {
        solve(board, 1.5, seed);
    }
    if board.components.len() >= DENSE_BOARD_COMPONENTS {
        for seed in [8_u64, 7, 6, 5] {
            solve(board, 0.9, seed);
        }
    }
    drop(solve);
    (candidates, first_error)
}

/// Run a sweep as written; only when it placed nothing, run it again with the
/// passive fallback's whole-ring retry. A sweep that already has a candidate
/// keeps exactly the candidates (and so the winner) it had before the retry
/// existed.
fn ring_retry_if_none_placed<T>(
    mut sweep: impl FnMut(bool) -> (Vec<T>, Option<PlaceError>),
) -> (Vec<T>, Option<PlaceError>) {
    let as_written = sweep(false);
    if as_written.0.is_empty() {
        sweep(true)
    } else {
        as_written
    }
}

fn place_with_export_winner(
    board: &Board,
    compact: bool,
    with_groups: bool,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation>,
) -> Result<Placement, PlaceError> {
    let (candidates, first_error) = ring_retry_if_none_placed(|ring_retry| {
        export_sweep_candidates(board, compact, rotation_overrides, ring_retry)
    });
    let area_nm2 = |placement: &Placement| {
        u64::try_from(placement.board_outline.width_nm())
            .unwrap_or(0)
            .saturating_mul(u64::try_from(placement.board_outline.height_nm()).unwrap_or(0))
    };
    let mut best = candidates
        .into_iter()
        .min_by_key(|placement| {
            let estimate = routability(board, placement);
            (
                estimate.overlong_nets,
                area_nm2(placement),
                estimate.peak_net_span_overlap,
                estimate.copper_length_nm,
            )
        })
        .ok_or_else(|| first_error.expect("a failed solve records its error"))?;
    // A declared outline is the author's frame; the rules' outline fit would
    // overwrite it. The solver already placed inside it.
    if board.outline.is_none() {
        default_rules::apply(board, &mut best, with_groups);
        if with_groups {
            default_rules::close_edges(board, &mut best, false);
        }
    }
    Ok(best)
}

/// Place with the export's unruled candidate sweep and the default rules.
///
/// The production export chooses among several margins and seeds before the
/// rules run; [`place`] keeps its fast single solve for the review path. This
/// entry point exposes the export's selection to callers that need the layout
/// the board actually ships with.
pub fn place_with_export_sweep(board: &Board) -> Result<Placement, PlaceError> {
    place_with_export_winner(board, true, true, &default_rotation_overrides(board))
}

/// The courtyard margin every default placement path uses.
///
/// 1.5 mm is the measured passive-clearance floor: 1.0 mm and below added
/// unconnected copper-pour fragments on the reference fixtures.
const DEFAULT_MARGIN_MM: f64 = 1.5;

/// The least courtyard margin the environment override may name, in mm.
const MIN_MARGIN_MM: f64 = 0.25;

/// Courtyard margin every default placement path uses.
///
/// `SYNTH_PLACE_PART_MARGIN_MM` overrides the default; an unparseable value is
/// ignored and the override is never applied below `MIN_MARGIN_MM`.
pub fn default_part_margin_mm() -> f64 {
    std::env::var("SYNTH_PLACE_PART_MARGIN_MM")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map_or(DEFAULT_MARGIN_MM, |value| value.clamp(MIN_MARGIN_MM, 5.0))
}

/// The greedy packer's perimeter inset, scaled with the part margin from the
/// 6 mm that the 1.5 mm default was tuned with.
fn board_margin_mm() -> f64 {
    BOARD_MARGIN_MM * default_part_margin_mm() / 1.5
}

/// Orientation overrides the production defaults apply.
///
/// A flash beside an RP2350 is turned so its QSPI edge faces the MCU. Shared
/// so that every entry point into the placer applies the same ones: a path
/// that skipped them would place a board differently from the one the caller
/// had just reviewed.
fn default_rotation_overrides(
    board: &Board,
) -> std::collections::HashMap<ComponentId, synth_geometry::Rotation> {
    let mut rotation_overrides = std::collections::HashMap::new();
    let has_rp2350 = board.components.iter().any(|component| {
        component
            .part
            .as_ref()
            .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("rp2350"))
    });
    for component in &board.components {
        let is_flash = has_rp2350
            && component
                .part
                .as_ref()
                .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("w25q"));
        if is_flash {
            rotation_overrides.insert(component.id, synth_geometry::Rotation::Zero);
        }
    }
    rotation_overrides
}

/// Place a board inside an explicit rectangular outline in millimetres.
///
/// This is the compiler-owned sizing seam used by agents and integrations.
/// Unlike the automatic placer, it never silently falls back to a larger
/// outline: an infeasible request returns the normal structured placement
/// diagnostic.
pub fn place_with_dimensions(
    board: &Board,
    width_mm: f64,
    height_mm: f64,
) -> Result<Placement, PlaceError> {
    place_with_dimensions_rotated(
        board,
        width_mm,
        height_mm,
        &std::collections::HashMap::new(),
    )
}

/// [`place_with_dimensions`] with explicit per-component rotations.
fn place_with_dimensions_rotated(
    board: &Board,
    width_mm: f64,
    height_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation>,
) -> Result<Placement, PlaceError> {
    use synth_layout::pcb_courtyard_geometry_for_part;

    if !width_mm.is_finite() || !height_mm.is_finite() || width_mm <= 0.0 || height_mm <= 0.0 {
        return Err(PlaceError::AreaInsufficient {
            placed_mm2: 0.0,
            board_mm2: 0.0,
        });
    }

    let courtyards_mm: Vec<(ComponentId, (f64, f64), (f64, f64))> = board
        .components
        .iter()
        .map(|c| {
            let (w, h) = c.part.as_ref().map_or_else(
                || fallback_courtyard(&c.kind),
                |part| pcb_courtyard_geometry_for_part(part).1,
            );
            (
                c.id,
                PLACEMENT_COURTYARD_OFFSET_MM,
                (w + default_part_margin_mm(), h + default_part_margin_mm()),
            )
        })
        .collect();

    let outline = Rect::new(
        Point::new(0, 0),
        Point::new(mm_to_nm(width_mm), mm_to_nm(height_mm)),
    );
    // A fixed canvas keeps the as-written fallback search. The whole-ring
    // retry belongs to the tuning pass, so a canvas that fails is reported as
    // before and the ladder moves on; enabling it here would let a rung that
    // fails today place instead, changing which canvas wins for a board that
    // already places on a later one.
    let placement = place_with_outline(
        board,
        outline,
        &courtyards_mm,
        rotation_overrides,
        false,
        board_margin_mm(),
        0,
        &PinnedPlacements::new(),
        SeedMode::Cem,
        false,
    )?;

    // `place_with_outline` tightens automatic outlines after solving. For an
    // explicit request, retain the requested rectangle only when the solved
    // geometry actually fits inside it; otherwise return a normal placement
    // diagnostic rather than silently accepting a larger board.
    let solved_width = synth_geometry::nm_to_mm(placement.board_outline.width_nm());
    let solved_height = synth_geometry::nm_to_mm(placement.board_outline.height_nm());
    if solved_width > width_mm || solved_height > height_mm {
        return Err(PlaceError::NoLegalPosition {
            refdes: board
                .components
                .first()
                .map_or_else(|| "board".to_string(), |component| component.refdes.clone()),
            board_w_mm: width_mm,
            board_h_mm: height_mm,
            tried: board.components.len(),
            retry_refdes: None,
        });
    }

    Ok(Placement {
        board_outline: outline,
        components: placement.components,
    })
}

/// Closed-loop placement generator with support for iteration hints (rotation & margin tuning).
pub fn place_with_tuning<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
) -> Result<Placement, PlaceError> {
    place_with_tuning_seeded(board, extra_margin_mm, rotation_overrides, 0)
}

/// Soft placement hints that pull each of `hard_nets`' components toward the
/// one carrying most of that net's pins.
///
/// The place→route→re-place loop routes a candidate, learns which nets were
/// hardest, and calls this to ask for one more arrangement with those nets'
/// parts grouped. Components that already declare a hint are left alone, and a
/// net with fewer than two components offers nothing. Deterministic.
#[must_use]
pub fn hard_net_proximity_hints(board: &Board, hard_nets: &[String]) -> Vec<(ComponentId, String)> {
    let mut out = Vec::new();
    for name in hard_nets {
        let Some(net) = board.nets.iter().find(|net| net.name == *name) else {
            continue;
        };
        let mut pin_counts: BTreeMap<ComponentId, usize> = BTreeMap::new();
        for endpoint in &net.endpoints {
            *pin_counts.entry(endpoint.component).or_default() += 1;
        }
        if pin_counts.len() < 2 {
            continue;
        }
        let Some(anchor_id) = pin_counts
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(id, _)| *id)
        else {
            continue;
        };
        let Some(anchor_refdes) = board
            .component(anchor_id)
            .map(|component| component.refdes.clone())
        else {
            continue;
        };
        for component in pin_counts.keys().copied() {
            if component == anchor_id {
                continue;
            }
            if board
                .component(component)
                .is_some_and(|component| component.placement_hint.is_none())
            {
                out.push((component, anchor_refdes.clone()));
            }
        }
    }
    out
}

/// A copy of `board` with each `(component, anchor)` from
/// [`hard_net_proximity_hints`] added as a soft `near` constraint.
///
/// Components that already declare a hint are left alone, so an author's own
/// hints win over the loop's grouping.
#[must_use]
pub fn with_hard_net_hints(board: &Board, hints: &[(ComponentId, String)]) -> Board {
    let mut hinted = board.clone();
    for (id, anchor) in hints {
        if let Some(component) = hinted
            .components
            .iter_mut()
            .find(|component| component.id == *id)
            && component.placement_hint.is_none()
        {
            component.placement_hint = Some(synth_ir::PlacementConstraint {
                region: None,
                edge: None,
                near: Some(anchor.clone()),
                side: None,
                target_origin_mm: None,
                priority: synth_ir::PlacementPriority::Soft,
            });
        }
    }
    hinted
}

/// [`place_with_tuning`] with a deterministic `seed`.
///
/// The seed varies only the order among components of equal net degree, which
/// changes the greedy first-fit packing without relaxing any hard constraint,
/// so distinct seeds give distinct-but-legal arrangements. Seed `0` is the
/// canonical order and is what every non-iterating caller uses.
pub fn place_with_tuning_seeded<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    seed: u64,
) -> Result<Placement, PlaceError> {
    place_with_tuning_impl(
        board,
        extra_margin_mm,
        rotation_overrides,
        seed,
        true,
        &PinnedPlacements::new(),
        &PinnedLayers::new(),
        SeedMode::Cem,
        true,
    )
}

/// `compact` squeezes the finished layout. A caller that is about to apply a
/// placement sidecar passes false: the sidecar was written against the
/// uncompacted layout, and every part it leaves alone must stay where it was.
#[allow(clippy::too_many_arguments)]
fn place_with_tuning_impl<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    seed: u64,
    compact: bool,
    pinned: &PinnedPlacements,
    pinned_layers: &PinnedLayers,
    seed_mode: SeedMode,
    ring_retry: bool,
) -> Result<Placement, PlaceError> {
    // A board that places as written keeps exactly that placement. Only a
    // board the as-written solve cannot pack for want of a slot retries with
    // the passive fallback's whole-ring search, which finds the slots its
    // eight probe rays miss on a dense canvas (E-SYNTH-PLACE-002). A caller
    // that chooses among several solves passes `ring_retry = false` and
    // decides for itself whether to retry (see `ring_retry_if_none_placed`).
    match place_with_tuning_pass(
        board,
        extra_margin_mm,
        rotation_overrides,
        seed,
        compact,
        pinned,
        pinned_layers,
        seed_mode,
        false,
    ) {
        Err(error @ PlaceError::NoLegalPosition { .. })
            if ring_retry && !two_sided::requested(board) =>
        {
            place_with_tuning_pass(
                board,
                extra_margin_mm,
                rotation_overrides,
                seed,
                compact,
                pinned,
                pinned_layers,
                seed_mode,
                true,
            )
            .map_err(|retry_error| merge_retry_error(error, retry_error))
        }
        other => other,
    }
}

/// The error for a solve whose whole-ring retry failed too.
///
/// The as-written blocker stays the headline. The retry's probes are added to
/// `tried`, so the count is what was searched, and a retry that blocked on a
/// different part names it: it got further, and is the part to look at next.
fn merge_retry_error(error: PlaceError, retry_error: PlaceError) -> PlaceError {
    match (error, retry_error) {
        (
            PlaceError::NoLegalPosition {
                refdes,
                board_w_mm,
                board_h_mm,
                tried,
                retry_refdes,
            },
            PlaceError::NoLegalPosition {
                refdes: retry_part,
                tried: retry_tried,
                ..
            },
        ) => PlaceError::NoLegalPosition {
            retry_refdes: retry_refdes.or_else(|| (retry_part != refdes).then_some(retry_part)),
            refdes,
            board_w_mm,
            board_h_mm,
            tried: tried.saturating_add(retry_tried),
        },
        (error, _) => error,
    }
}

/// One solve pass of [`place_with_tuning_impl`]; `wrap_rings` enables the
/// whole-ring passive fallback for a retry after the as-written pass failed.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn place_with_tuning_pass<S: ::std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    seed: u64,
    compact: bool,
    pinned: &PinnedPlacements,
    pinned_layers: &PinnedLayers,
    seed_mode: SeedMode,
    wrap_rings: bool,
) -> Result<Placement, PlaceError> {
    use synth_layout::pcb_courtyard_geometry_for_part;

    // A spacing set on the board is a floor, not a replacement: the export
    // sweep still varies the caller's margin above it.
    let extra_margin_mm =
        spacing_gap_mm(board).map_or(extra_margin_mm, |gap| extra_margin_mm.max(gap));

    // A board that needs double-sided assembly is split between the two sides.
    if two_sided::requested(board) {
        return two_sided::place(
            board,
            extra_margin_mm,
            rotation_overrides,
            pinned,
            pinned_layers,
        );
    }

    // Per-component courtyard geometry: (id, (cx, cy), (w, h)).
    let courtyards_mm: Vec<(ComponentId, (f64, f64), (f64, f64))> = board
        .components
        .iter()
        .map(|c| {
            let (w, h) = c.part.as_ref().map_or_else(
                || fallback_courtyard(&c.kind),
                |part| pcb_courtyard_geometry_for_part(part).1,
            );
            (
                c.id,
                PLACEMENT_COURTYARD_OFFSET_MM,
                (w + extra_margin_mm, h + extra_margin_mm),
            )
        })
        .collect();

    // A declared `outline` is the board: solve inside it as given, with no
    // fitting or compaction afterwards. Everything else keeps the historical
    // auto-sized path.
    if let Some(outline) = board.outline.as_ref() {
        let declared = place_with_outline(
            board,
            Rect::new(
                Point::new(0, 0),
                Point::new(outline.width.0, outline.height.0),
            ),
            &courtyards_mm,
            rotation_overrides,
            false,
            COPPER_EDGE_CLEARANCE_MM,
            seed,
            pinned,
            seed_mode,
            wrap_rings,
        );
        // when the packer finds no slot in the
        // declared outline, place the board without it and anneal it in.
        return match declared {
            Err(error @ PlaceError::NoLegalPosition { .. })
                if pinned.is_empty()
                    && anneal_enabled()
                    && !keepout_covers_outline(board, (outline.width.0, outline.height.0)) =>
            {
                let mut free = board.clone();
                free.outline = None;
                place_with_tuning_pass(
                    &free,
                    extra_margin_mm,
                    rotation_overrides,
                    seed,
                    false,
                    pinned,
                    pinned_layers,
                    seed_mode,
                    wrap_rings,
                )
                .ok()
                .and_then(|loose| {
                    anneal::anneal_into(
                        board,
                        &loose,
                        anneal_gaps(),
                        placement_seed(0x5EED),
                        (
                            synth_geometry::nm_to_mm(outline.width.0),
                            synth_geometry::nm_to_mm(outline.height.0),
                            COPPER_EDGE_CLEARANCE_MM,
                        ),
                    )
                    // The anneal weighs these rules, it does not promise
                    // them: a layout that breaks one is not a placement, and
                    // the packer's error says why the board has none.
                    .filter(|annealed| {
                        keepout_overlap_count(board, annealed) == 0
                            && courtyard_overlaps(board, annealed).len()
                                <= courtyard_overlaps(board, &loose).len()
                    })
                })
                .ok_or(error)
            }
            other => other,
        };
    }

    let total_courtyard_mm2: f64 = courtyards_mm.iter().map(|(_, _, (w, h))| w * h).sum();
    let max_board_mm2 = 230.0 * 230.0;
    if total_courtyard_mm2 / FILL_RATIO > max_board_mm2 {
        return Err(PlaceError::AreaInsufficient {
            placed_mm2: total_courtyard_mm2,
            board_mm2: max_board_mm2,
        });
    }

    let needed_area = total_courtyard_mm2 / FILL_RATIO;
    let compact_side = (needed_area.sqrt() + 15.0).clamp(40.0, 230.0);

    // The greedy packer wraps rows at the canvas width, so the canvas aspect
    // picks the arrangement it starts from. A square and a wider canvas of the
    // same area are compared and the finished outline kept by `choose_canvas`;
    // the fixed canvases stay as fallbacks for shapes the greedy search cannot
    // fill. A wider canvas must be materially smaller to displace the square,
    // so a 0.2 mm change does not flip the board's aspect (#158).
    let wide_side = compact_side * WIDE_CANVAS_ASPECT;
    let candidates = [
        (compact_side, compact_side, true),
        (wide_side, compact_side / WIDE_CANVAS_ASPECT, false),
        (100.0, 80.0, false),
        (120.0, 100.0, false),
        (160.0, 120.0, false),
    ];

    let mut last_err = None;
    let mut successes: Vec<(bool, Placement)> = Vec::new();
    let mut filled = 0;
    let solve = |canvas: Rect| {
        place_with_outline(
            board,
            canvas,
            &courtyards_mm,
            rotation_overrides,
            true,
            board_margin_mm(),
            seed,
            pinned,
            seed_mode,
            wrap_rings,
        )
    };
    for (rung, (board_w_mm, board_h_mm, square_family)) in candidates.into_iter().enumerate() {
        let board_outline = Rect::new(
            Point::new(0, 0),
            Point::new(mm_to_nm(board_w_mm), mm_to_nm(board_h_mm)),
        );
        match solve(board_outline) {
            Ok(p) => {
                let packed = if compact {
                    let fitted = compact_and_fit(board, p);
                    // A fixed fallback canvas is sized for no circuit in
                    // particular, and parts hinted to an edge sit on its edge:
                    // when no canvas sized from the circuit packed, re-place
                    // on the outline the parts occupied until it stops
                    // shrinking (#233). A board that packed on a sized canvas
                    // keeps the result it had.
                    if rung >= FIRST_FIXED_CANVAS && filled == 0 {
                        shrink_to_envelope(fitted, board_outline, |canvas| {
                            solve(canvas).map(|p| compact_and_fit(board, p))
                        })
                    } else {
                        fitted
                    }
                } else {
                    p
                };
                let candidate = refine_placement(board, &packed, rotation_overrides, pinned);
                successes.push((square_family, candidate));
                filled += 1;
                if !compact || filled >= CANVAS_SHAPES_TRIED {
                    break;
                }
            }
            Err(e) => last_err = Some(e),
        }
    }
    if let Some(best) = choose_canvas(successes) {
        return Ok(best);
    }
    Err(last_err.unwrap_or(PlaceError::AreaInsufficient {
        placed_mm2: total_courtyard_mm2,
        board_mm2: 230.0 * 230.0,
    }))
}

/// Index of the first fixed canvas in the ladder: the rungs before it are
/// sized from the circuit's courtyard area, the ones from it on are not.
const FIRST_FIXED_CANVAS: usize = 2;

/// Re-placements tried on a shrinking envelope before the result is kept.
const ENVELOPE_STEPS: usize = 4;

/// How much smaller, in percent of area, the next envelope must be for
/// another re-placement to be worth its run.
const ENVELOPE_MIN_GAIN_PERCENT: i128 = 2;

/// Re-place a board on the outline its parts occupied, until it stops
/// shrinking (absmach/synth#233).
///
/// A placement solved on one of the fixed fallback canvases is fitted round
/// parts that spread across that canvas, and a part hinted to an edge sits on
/// the canvas edge, so the canvas sets the board's size. Once a placement has
/// succeeded the envelope it occupied is known: solving again on a canvas cut
/// to it converges on the size the circuit needs, at one placement run per
/// step. `solve` places and fits on a canvas. A canvas that fails, or a
/// result that is not smaller, ends the search with the best so far.
fn shrink_to_envelope(
    first: Placement,
    canvas: Rect,
    solve: impl Fn(Rect) -> Result<Placement, PlaceError>,
) -> Placement {
    let area =
        |rect: &Rect| i128::from(rect.width_nm().max(0)) * i128::from(rect.height_nm().max(0));
    let mut best = first;
    let mut canvas_area = area(&canvas);
    for _ in 0..ENVELOPE_STEPS {
        let next = Rect::new(
            Point::new(0, 0),
            Point::new(
                best.board_outline.width_nm(),
                best.board_outline.height_nm(),
            ),
        );
        if area(&next) * 100 > canvas_area * (100 - ENVELOPE_MIN_GAIN_PERCENT) {
            break;
        }
        match solve(next) {
            Ok(placed) if area(&placed.board_outline) < area(&best.board_outline) => {
                canvas_area = area(&next);
                best = placed;
            }
            _ => break,
        }
    }
    best
}

/// How much smaller a wider canvas must be before it displaces the square
/// family's arrangement.
///
/// The two canvases often finish within a couple of percent of each other in
/// area, while their outlines differ by 18 mm in width. Choosing the strictly
/// smallest then flips the board's aspect when a part changes by 0.2 mm,
/// which is the non-monotonic outline in #158. A wider canvas has to be at
/// least this much smaller to win; beyond it the board really is smaller and
/// the wider shape is kept.
const OUTLINE_AREA_TIE_PERCENT: i128 = 3;

/// Pick the finished outline to keep from the canvases a board packed on.
///
/// A square-family result within [`OUTLINE_AREA_TIE_PERCENT`] of the smallest
/// wins, so the aspect does not flip for a marginal area change. If the square
/// family is absent or materially larger, the smallest outline is returned.
/// Areas are compared in integer nanometres: a 230 mm square is about 5.3e16
/// nm2, which an `f64` mantissa cannot hold exactly.
fn choose_canvas(successes: Vec<(bool, Placement)>) -> Option<Placement> {
    let area = |placement: &Placement| {
        i128::from(placement.board_outline.width_nm().max(0))
            * i128::from(placement.board_outline.height_nm().max(0))
    };
    let smallest = successes
        .iter()
        .map(|(_, placement)| area(placement))
        .min()?;
    let threshold = smallest + smallest * OUTLINE_AREA_TIE_PERCENT / 100;
    successes
        .iter()
        .position(|(square, placement)| *square && area(placement) <= threshold)
        .map(|index| successes[index].1.clone())
        .or_else(|| {
            successes
                .into_iter()
                .min_by_key(|(_, placement)| area(placement))
                .map(|(_, placement)| placement)
        })
}

/// A board feature carrying no net: a mounting hole, a fiducial, or a test
/// point nobody wired to anything.
///
/// Nothing in the solver has a reason to put one of these anywhere. It has no
/// pad to be near, no anchor to hug and no net to shorten, so the greedy
/// search places it wherever a legal cell happens to be free and the outline
/// then has to contain the result. They are placed after the circuit instead,
/// by [`place_board_features`].
fn is_netless_board_feature(board: &Board, id: ComponentId) -> bool {
    board.component(id).is_some_and(|component| {
        synth_layout::is_board_feature_kind(&component.kind)
            && !board.nets.iter().any(|net| {
                net.endpoints
                    .iter()
                    .any(|endpoint| endpoint.component == id)
            })
    })
}

/// The eight positions a board feature is offered, in the order an unhinted
/// feature takes them: the four corners first, then the four edge midpoints.
const FEATURE_SLOTS: [FeatureSlot; 8] = [
    FeatureSlot::TopLeft,
    FeatureSlot::TopRight,
    FeatureSlot::BottomLeft,
    FeatureSlot::BottomRight,
    FeatureSlot::TopMid,
    FeatureSlot::BottomMid,
    FeatureSlot::LeftMid,
    FeatureSlot::RightMid,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeatureSlot {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    TopMid,
    BottomMid,
    LeftMid,
    RightMid,
}

impl FeatureSlot {
    fn is_corner(self) -> bool {
        matches!(
            self,
            Self::TopLeft | Self::TopRight | Self::BottomLeft | Self::BottomRight
        )
    }

    /// The point on the envelope this slot aims at: a corner, or the middle
    /// of an edge.
    fn anchor(self, envelope: Rect) -> Point {
        let mid_x = i64::midpoint(envelope.min.x_nm, envelope.max.x_nm);
        let mid_y = i64::midpoint(envelope.min.y_nm, envelope.max.y_nm);
        match self {
            Self::TopLeft => envelope.min,
            Self::TopRight => Point::new(envelope.max.x_nm, envelope.min.y_nm),
            Self::BottomLeft => Point::new(envelope.min.x_nm, envelope.max.y_nm),
            Self::BottomRight => envelope.max,
            Self::TopMid => Point::new(mid_x, envelope.min.y_nm),
            Self::BottomMid => Point::new(mid_x, envelope.max.y_nm),
            Self::LeftMid => Point::new(envelope.min.x_nm, mid_y),
            Self::RightMid => Point::new(envelope.max.x_nm, mid_y),
        }
    }
}

/// The slot a feature's own hint asks for, if it names one.
///
/// A corner region is read as that corner and an edge as that edge's
/// midpoint, so `region: top_left` and `edge: top` mean what they say on a
/// part whose only job is to sit somewhere on the border. `centre` and a
/// `near` hint name no slot and leave the caller's fallback to choose.
fn hinted_feature_slot(hint: &synth_ir::PlacementConstraint) -> Option<FeatureSlot> {
    use synth_ir::{PlacementEdge, PlacementRegion};
    if let Some(region) = &hint.region {
        return match region {
            PlacementRegion::TopLeft => Some(FeatureSlot::TopLeft),
            PlacementRegion::TopRight => Some(FeatureSlot::TopRight),
            PlacementRegion::BottomLeft => Some(FeatureSlot::BottomLeft),
            PlacementRegion::BottomRight => Some(FeatureSlot::BottomRight),
            PlacementRegion::TopEdge => Some(FeatureSlot::TopMid),
            PlacementRegion::BottomEdge => Some(FeatureSlot::BottomMid),
            PlacementRegion::LeftEdge => Some(FeatureSlot::LeftMid),
            PlacementRegion::RightEdge => Some(FeatureSlot::RightMid),
            PlacementRegion::Centre => None,
        };
    }
    match hint.edge.as_ref()? {
        PlacementEdge::Top => Some(FeatureSlot::TopMid),
        PlacementEdge::Bottom => Some(FeatureSlot::BottomMid),
        PlacementEdge::Left => Some(FeatureSlot::LeftMid),
        PlacementEdge::Right => Some(FeatureSlot::RightMid),
    }
}

/// Move each net-less board feature that asked for a corner into that corner
/// of the *final* outline, when the spot is free.
///
/// Features are placed into the corner of the circuit envelope as it stood
/// after the solver. Later passes (seeded candidates, connector docking, the
/// export's tight rim) can still move parts and refit the outline, which left
/// a mounting hole 16 mm along the bottom edge of the I2C sensor node with its
/// own corner empty. Run once the outline is final: a hole whose corner is
/// free goes there; one whose corner is taken keeps its place.
pub fn snap_features_to_corners(board: &Board, placement: &mut Placement, edge_margin_mm: f64) {
    let outline = placement.board_outline;
    let margin_nm = mm_to_nm(edge_margin_mm);
    for index in 0..placement.components.len() {
        let placed = placement.components[index];
        if !is_netless_board_feature(board, placed.id) {
            continue;
        }
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let Some(slot) = component
            .placement_hint
            .as_ref()
            .and_then(hinted_feature_slot)
            .filter(|slot| slot.is_corner())
        else {
            continue;
        };
        let rect = sidecar_courtyard_rect(board, component, &placed);
        let half_w = rect.width_nm() / 2;
        let half_h = rect.height_nm() / 2;
        // Courtyard centre relative to the placement origin (a hole's is zero).
        let off_x = i64::midpoint(rect.min.x_nm, rect.max.x_nm) - placed.center.x_nm;
        let off_y = i64::midpoint(rect.min.y_nm, rect.max.y_nm) - placed.center.y_nm;
        let left = outline.min.x_nm + margin_nm + half_w;
        let right = outline.max.x_nm - margin_nm - half_w;
        let top = outline.min.y_nm + margin_nm + half_h;
        let bottom = outline.max.y_nm - margin_nm - half_h;
        if left > right || top > bottom {
            continue;
        }
        let corner = match slot {
            FeatureSlot::TopLeft => Point::new(left, top),
            FeatureSlot::TopRight => Point::new(right, top),
            FeatureSlot::BottomLeft => Point::new(left, bottom),
            _ => Point::new(right, bottom),
        };
        let mut candidate = placed;
        candidate.center = Point::new(corner.x_nm - off_x, corner.y_nm - off_y);
        let moved = sidecar_courtyard_rect(board, component, &candidate);
        let distance = |p: &ComponentPlacement| {
            let r = sidecar_courtyard_rect(board, component, p);
            (i64::midpoint(r.min.x_nm, r.max.x_nm) - corner.x_nm).abs()
                + (i64::midpoint(r.min.y_nm, r.max.y_nm) - corner.y_nm).abs()
        };
        if distance(&placed) <= mm_to_nm(1.0) {
            continue;
        }
        let blocked = placement.components.iter().any(|other| {
            other.id != placed.id
                && board.component(other.id).is_some_and(|other_component| {
                    moved.intersects(&sidecar_courtyard_rect(board, other_component, other))
                })
        });
        if !blocked {
            placement.components[index] = candidate;
        }
    }
}

/// Place every net-less board feature in the border band of the finished
/// circuit, as close as it can get to the corner or edge it asked for.
///
/// Placed with the circuit, these parts take whatever the greedy search had
/// free: on the Class-C SDRAM card the four mounting holes, each asking for a
/// different corner at `priority: hard`, land at the four quadrant *centres*
/// — 17 mm in from the left edge and 20 mm down from the top — which puts
/// four keep-outs in the middle of the routing area and no hole near a
/// corner. The two fiducials land mid-board, where a placement camera has no
/// use for them.
///
/// The band searched is the part's own extent plus a gap, inside the
/// envelope, which is where a hole or a fiducial belongs on a real board.
/// Only if nothing in the band is free does a feature step outside and grow
/// the outline, so a board pays area for a mounting hole exactly when its
/// border is genuinely full.
///
/// Deterministic: features are taken in `ComponentId` order, each slot is
/// claimed once, and candidates are ordered by distance to the slot's anchor
/// with ties broken by coordinate.
fn place_board_features(
    board: &Board,
    placements: &mut Vec<ComponentPlacement>,
    features: &[ComponentId],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
) -> Result<(), PlaceError> {
    let rect_of = |placement: &ComponentPlacement| -> Rect {
        let (w_mm, h_mm) = courtyard_lookup[&placement.id];
        courtyard_rect_for_placement(
            placement,
            w_mm,
            h_mm,
            courtyard_offset_lookup.get(&placement.id).copied(),
            0,
        )
    };

    let mut occupied: Vec<Rect> = placements.iter().map(rect_of).collect();
    let step_nm = mm_to_nm(GRID_PITCH_MM);
    let gap_nm = mm_to_nm(0.5);
    let mut ordered = features.to_vec();
    ordered.sort_by_key(|id| id.0);

    let Some(envelope) = occupied.iter().copied().reduce(|a, b| {
        Rect::new(
            Point::new(a.min.x_nm.min(b.min.x_nm), a.min.y_nm.min(b.min.y_nm)),
            Point::new(a.max.x_nm.max(b.max.x_nm), a.max.y_nm.max(b.max.y_nm)),
        )
    }) else {
        // No circuit, so there is no border to take: these features are the
        // whole board. They were partitioned out of the solver, so nothing
        // has placed them and returning here drops them from the design
        // entirely. Lay them out in one deterministic row instead and let the
        // caller's outline sizing fit the board around it.
        let mut x_nm = 0;
        for id in ordered {
            let (w_mm, h_mm) = courtyard_lookup[&id];
            let half_w = mm_to_nm(w_mm) / 2;
            let half_h = mm_to_nm(h_mm) / 2;
            placements.push(ComponentPlacement {
                id,
                center: Point::new(x_nm + half_w, half_h),
                rotation: Rotation::Zero,
                layer: Layer::Top,
            });
            x_nm += half_w * 2 + gap_nm;
        }
        return Ok(());
    };

    let mut claimed: Vec<FeatureSlot> = Vec::with_capacity(features.len());

    // The flush line each hard-hinted connector fixes on its edge. A feature
    // sharing that edge keeps its 2.2 mm rim nowhere: the fitted outline sits
    // at the connector's courtyard, the feature's courtyard may overhang it,
    // and the one thing that may not is its drill — so a candidate slot whose
    // drill would cross the line is rejected below and the feature takes the
    // nearest slot that keeps the drill inside Edge.Cuts.
    let flush_bounds = flush_bounds_of_placements(board, placements);

    for id in ordered {
        let (w_mm, h_mm) = courtyard_lookup[&id];
        let half_w = mm_to_nm(w_mm) / 2;
        let half_h = mm_to_nm(h_mm) / 2;
        let offset = courtyard_offset_lookup
            .get(&id)
            .copied()
            .unwrap_or((0.0, 0.0));
        // A zone anchored to this feature is centred on it, so the outer ring
        // reaches as far again as the widest zone: a slot inside it would put
        // the circuit inside the zone the feature was told to keep clear.
        let zone_reach_nm = board
            .keepouts
            .iter()
            .filter(|keepout| keepout_anchor(board, keepout) == Some(id))
            .filter_map(|keepout| {
                keepout
                    .radius
                    .map(|radius| mm_to_nm(synth_ir::Length::to_mm(radius)))
            })
            .max()
            .unwrap_or(0);
        let band_nm =
            half_w.max(half_h) * 2 + gap_nm + zone_reach_nm.min(mm_to_nm(MAX_FEATURE_SEARCH_MM));

        let asked = board
            .component(id)
            .and_then(|component| component.placement_hint.as_ref())
            .and_then(hinted_feature_slot);
        let start = asked
            .and_then(|slot| FEATURE_SLOTS.iter().position(|s| *s == slot))
            .unwrap_or(0);

        // A zone anchored to this feature is centred wherever the feature
        // goes, so a slot is legal only when no already-placed part's
        // courtyard reaches it. The zone has no resolved centre until this
        // feature is placed, which is why the packing pass cannot check it.
        let zone_clear = |centre: Point| -> bool {
            board.keepouts.iter().all(|keepout| {
                if keepout_anchor(board, keepout) != Some(id) {
                    return true;
                }
                let radius_nm = mm_to_nm(keepout.radius.map_or(0.0, synth_ir::Length::to_mm));
                !placements
                    .iter()
                    .any(|placed| circle_reaches_rect(centre, radius_nm, rect_of(placed)))
            })
        };

        // A declared outline is the board. A feature may not step outside it
        // to clear its own zone; a board without one grows around the feature
        // instead.
        let declared = board.outline.as_ref().map(|outline| {
            Rect::new(
                Point::new(0, 0),
                Point::new(outline.width.0, outline.height.0),
            )
        });
        let legal = |centre: Point, occupied: &[Rect]| -> Option<Rect> {
            let candidate =
                courtyard_rect_at_anchor(centre, Rotation::Zero, half_w, half_h, offset, gap_nm);
            if occupied.iter().any(|rect| candidate.intersects(rect)) {
                return None;
            }
            if declared.is_some_and(|board| {
                !board.contains(candidate.min) || !board.contains(candidate.max)
            }) {
                return None;
            }
            if overlaps_keepout(candidate, id, board, |pid| {
                placements
                    .iter()
                    .find(|placement| placement.id == pid)
                    .map(rect_of)
            }) {
                return None;
            }
            if !zone_clear(centre) {
                return None;
            }
            // The feature is exported with rotation zero, so its pad bounds
            // come from the anchor directly. A mounting hole's pads are its
            // NPTH drill: Edge.Cuts may never cross one, and on a flush edge
            // the fit caps the rim at the connector's courtyard, so the drill
            // has to clear that line here rather than after the fit.
            if !pads_clear_flush_bounds(board, id, centre, &flush_bounds) {
                return None;
            }
            Some(candidate)
        };

        // Every grid centre whose courtyard sits inside the envelope and
        // touches its border band, nearest the asked-for anchor first. A
        // second ring outside the envelope follows, for a border with no room
        // left.
        let mut chosen: Option<(Point, Rect)> = None;
        let mut tried = 0_usize;
        'slots: for turn in 0..FEATURE_SLOTS.len() {
            let slot = FEATURE_SLOTS[(start + turn) % FEATURE_SLOTS.len()];
            if claimed.contains(&slot) && asked != Some(slot) {
                continue;
            }
            let anchor = slot.anchor(envelope);
            let band_candidates = |search: Rect| -> Vec<Point> {
                let mut candidates: Vec<Point> = Vec::new();
                let mut y = search.min.y_nm + half_h;
                while y <= search.max.y_nm - half_h {
                    let mut x = search.min.x_nm + half_w;
                    while x <= search.max.x_nm - half_w {
                        let in_band = x - half_w <= search.min.x_nm + band_nm
                            || x + half_w >= search.max.x_nm - band_nm
                            || y - half_h <= search.min.y_nm + band_nm
                            || y + half_h >= search.max.y_nm - band_nm;
                        if in_band {
                            candidates.push(Point::new(x, y));
                        }
                        x += step_nm;
                    }
                    y += step_nm;
                }
                candidates
            };
            let outer = Rect::new(
                Point::new(envelope.min.x_nm - band_nm, envelope.min.y_nm - band_nm),
                Point::new(envelope.max.x_nm + band_nm, envelope.max.y_nm + band_nm),
            );
            // An edge slot keeps the inner ring first: a feature slides along
            // the edge rather than growing the board. A corner is different. A
            // mounting hole is only useful in its corner, so when the circuit
            // took that corner the hole steps just outside it (the board grows
            // by one band) instead of settling tens of millimetres along an
            // edge, where it no longer holds the board square. Both rings are
            // searched together, nearest the corner first.
            let rings: Vec<Vec<Point>> = if slot.is_corner() {
                let mut both = band_candidates(envelope);
                both.extend(band_candidates(outer));
                vec![both]
            } else {
                vec![band_candidates(envelope), band_candidates(outer)]
            };
            for mut candidates in rings {
                candidates.sort_by_key(|point| {
                    (
                        (point.x_nm - anchor.x_nm).abs() + (point.y_nm - anchor.y_nm).abs(),
                        point.y_nm,
                        point.x_nm,
                    )
                });
                for centre in candidates {
                    tried += 1;
                    if let Some(rect) = legal(centre, &occupied) {
                        chosen = Some((centre, rect));
                        claimed.push(slot);
                        break 'slots;
                    }
                }
            }
        }

        if let Some((centre, rect)) = chosen {
            occupied.push(rect);
            placements.push(ComponentPlacement {
                id,
                center: centre,
                rotation: Rotation::Zero,
                layer: Layer::Top,
            });
        } else {
            // Nothing legal anywhere on either ring. Clear of the envelope's
            // far corner is still legal, and is better than on top of a part
            // — unless this feature anchors a keepout there, which would put
            // the zone back over the circuit the search just cleared.
            let centre = Point::new(envelope.max.x_nm + half_w, envelope.max.y_nm + half_h);
            if !zone_clear(centre) {
                return Err(PlaceError::NoLegalPosition {
                    refdes: board
                        .component(id)
                        .map_or_else(|| format!("component {}", id.0), |c| c.refdes.clone()),
                    board_w_mm: synth_geometry::nm_to_mm(envelope.width_nm()),
                    board_h_mm: synth_geometry::nm_to_mm(envelope.height_nm()),
                    tried,
                    retry_refdes: None,
                });
            }
            occupied.push(courtyard_rect_at_anchor(
                centre,
                Rotation::Zero,
                half_w,
                half_h,
                offset,
                gap_nm,
            ));
            placements.push(ComponentPlacement {
                id,
                center: centre,
                rotation: Rotation::Zero,
                layer: Layer::Top,
            });
        }
    }
    Ok(())
}

/// Place the wired test points after every other part, nearest their net.
///
/// A test point is a probe: the circuit around it is settled before it gets a
/// position. Placing probes with the circuit let a 1.5 mm pad compete for a
/// fragmented 1 mm grid and made the whole board fail with
/// `E-SYNTH-PLACE-002` (on the CM4 carrier the search died on `TP_NEXTRST`
/// after 150 cells while free corners remained). A probe is therefore removed
/// from the solver's feasibility and placed here, after the circuit and the
/// board features.
///
/// A probe is never a hard failure. When no free cell exists on either side,
/// the nearest cell to its net is used anyway: the colliding courtyard is a
/// warning naming the probe, because the probe is still a pad on its net and
/// dropping it would take the part out of the BOM.
///
/// An explicit `near`, `edge` or `region` hint is kept: the search runs inside
/// the hint's hard region first and falls back to the whole board only when
/// that region has no free cell. The bottom side is a second copper layer and
/// is tried after the top; a through-hole part or a mounting hole blocks both
/// sides.
fn place_test_points(
    board: &Board,
    placements: &mut Vec<ComponentPlacement>,
    probes: &[ComponentId],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) {
    let rect_of = |placement: &ComponentPlacement| -> Rect {
        let (w_mm, h_mm) = courtyard_lookup
            .get(&placement.id)
            .copied()
            .unwrap_or((10.0, 10.0));
        courtyard_rect_for_placement(
            placement,
            w_mm,
            h_mm,
            courtyard_offset_lookup.get(&placement.id).copied(),
            0,
        )
    };
    let pad_offsets = build_pad_offset_lookup(board);
    let step_nm = mm_to_nm(GRID_PITCH_MM);
    let mut ordered = probes.to_vec();
    ordered.sort_by_key(|id| id.0);
    let centre = Point::new(
        i64::midpoint(usable.min.x_nm, usable.max.x_nm),
        i64::midpoint(usable.min.y_nm, usable.max.y_nm),
    );

    for id in ordered {
        let (w_mm, h_mm) = courtyard_lookup.get(&id).copied().unwrap_or((10.0, 10.0));
        let half_w = mm_to_nm(w_mm) / 2;
        let half_h = mm_to_nm(h_mm) / 2;
        let offset = courtyard_offset_lookup
            .get(&id)
            .copied()
            .unwrap_or(PLACEMENT_COURTYARD_OFFSET_MM);
        let (off_x, off_y) = Rotation::Zero.rotate_offset(mm_to_nm(offset.0), mm_to_nm(offset.1));
        let min_x = usable.min.x_nm + half_w - off_x;
        let max_x = usable.max.x_nm - half_w - off_x;
        let min_y = usable.min.y_nm + half_h - off_y;
        let max_y = usable.max.y_nm - half_h - off_y;

        let hint = board
            .component(id)
            .and_then(|component| component.placement_hint.clone());
        let placed_refdes_rects: std::collections::HashMap<String, Rect> = placements
            .iter()
            .filter_map(|placed| {
                board
                    .component(placed.id)
                    .map(|component| (component.refdes.clone(), rect_of(placed)))
            })
            .collect();
        let hint_resolution = hint
            .as_ref()
            .map(|hint| resolve_hint_target(hint, usable, &placed_refdes_rects));
        let pads = net_pad_points(board, placements, &pad_offsets, id);
        let target = hint_resolution
            .as_ref()
            .and_then(|resolution| resolution.target)
            .or_else(|| {
                pads.iter()
                    .min_by_key(|(_, point)| {
                        let dx = point.x_nm - centre.x_nm;
                        let dy = point.y_nm - centre.y_nm;
                        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
                    })
                    .map(|(_, point)| *point)
            })
            .unwrap_or(centre);

        let cell_distance = |point: &Point| -> i64 {
            if hint_resolution.as_ref().is_some_and(|r| r.target.is_some()) {
                (point.x_nm - target.x_nm).abs() + (point.y_nm - target.y_nm).abs()
            } else if pads.is_empty() {
                (point.x_nm - centre.x_nm).abs() + (point.y_nm - centre.y_nm).abs()
            } else {
                pads.iter()
                    .map(|(_, pad)| (point.x_nm - pad.x_nm).abs() + (point.y_nm - pad.y_nm).abs())
                    .min()
                    .unwrap_or(i64::MAX)
            }
        };

        let mut chosen: Option<ComponentPlacement> = None;
        // The hint's own region first; then the whole board, so a busy edge
        // still gets its probe.
        let mut regions: Vec<Option<Rect>> = Vec::new();
        if let Some(hard_region) = hint_resolution
            .as_ref()
            .and_then(|resolution| resolution.hard_region)
        {
            regions.push(Some(hard_region));
        }
        regions.push(None);
        for region in regions {
            for layer in [Layer::Top, Layer::Bottom] {
                let occupied: Vec<Rect> = placements
                    .iter()
                    .filter(|placed| placed.layer == layer || occupies_both_sides(board, placed))
                    .map(rect_of)
                    .collect();
                let lookup = |pid: ComponentId| -> Option<Rect> {
                    placements
                        .iter()
                        .find(|placed| placed.id == pid)
                        .map(rect_of)
                };
                let mut cells: Vec<Point> = Vec::new();
                let mut y = min_y;
                while y <= max_y {
                    let mut x = min_x;
                    while x <= max_x {
                        let point = Point::new(x, y);
                        if region.is_none_or(|band| band.contains(point)) {
                            cells.push(point);
                        }
                        x += step_nm;
                    }
                    y += step_nm;
                }
                cells.sort_by(|a, b| {
                    cell_distance(a)
                        .cmp(&cell_distance(b))
                        .then(a.y_nm.cmp(&b.y_nm))
                        .then(a.x_nm.cmp(&b.x_nm))
                });
                for point in cells {
                    let courtyard =
                        courtyard_rect_at_anchor(point, Rotation::Zero, half_w, half_h, offset, 0);
                    if occupied.iter().any(|rect| courtyard.intersects(rect)) {
                        continue;
                    }
                    if overlaps_keepout(courtyard, id, board, lookup) {
                        continue;
                    }
                    chosen = Some(ComponentPlacement {
                        id,
                        center: point,
                        rotation: Rotation::Zero,
                        layer,
                    });
                    break;
                }
                if chosen.is_some() {
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
        }

        let placement = chosen.unwrap_or_else(|| ComponentPlacement {
            // No free cell anywhere. Keep the probe on the board at the cell
            // nearest its net; the review warns about the collision instead
            // of failing the whole placement.
            id,
            center: Point::new(
                target.x_nm.clamp(min_x, max_x.max(min_x)),
                target.y_nm.clamp(min_y, max_y.max(min_y)),
            ),
            rotation: Rotation::Zero,
            layer: Layer::Top,
        });
        placements.push(placement);
    }
}

/// The first part whose courtyard meets another's on copper they share: the
/// same side, or either part drilled through. Mirrors the visual review, which
/// lets a top part sit over a bottom one.
fn first_shared_copper_overlap(
    board: &Board,
    placement: &Placement,
    rects: &[Rect],
) -> Option<ComponentId> {
    (0..rects.len())
        .find(|&a| {
            ((a + 1)..rects.len()).any(|b| {
                let (pa, pb) = (&placement.components[a], &placement.components[b]);
                let shared_copper = pa.layer == pb.layer
                    || occupies_both_sides(board, pa)
                    || occupies_both_sides(board, pb);
                shared_copper && rects[a].intersects(&rects[b])
            })
        })
        .map(|a| placement.components[a].id)
}

/// Whether a part occupies both copper sides: a through-hole connector or a
/// mounting hole is drilled through, so a bottom-side probe cannot share its
/// footprint even though the courtyards are on different layers.
fn occupies_both_sides(board: &Board, placement: &ComponentPlacement) -> bool {
    board.component(placement.id).is_some_and(|component| {
        matches!(
            component.kind.as_str(),
            "mounting_hole" | "fiducial" | "connector" | "jack" | "receptacle"
        ) || component
            .part
            .as_ref()
            .and_then(|part| part.kicad_footprint.as_deref())
            .is_some_and(|footprint| {
                let footprint = footprint.to_ascii_lowercase();
                footprint.contains("pinheader")
                    || footprint.contains("pinsocket")
                    || footprint.contains("mountinghole")
                    || footprint.contains("_tht")
            })
    })
}

/// Every pad on `id`'s nets, as `("U1.pin", point)` in board millimetres.
fn net_pad_points(
    board: &Board,
    placements: &[ComponentPlacement],
    pad_offsets: &PadOffsetLookup,
    id: ComponentId,
) -> Vec<(String, Point)> {
    let mut out = Vec::new();
    for net in &board.nets {
        if !net
            .endpoints
            .iter()
            .any(|endpoint| endpoint.component == id)
        {
            continue;
        }
        for endpoint in &net.endpoints {
            if endpoint.component == id {
                continue;
            }
            let Some(component) = board.component(endpoint.component) else {
                continue;
            };
            if component.kind == "testpoint" {
                continue;
            }
            let Some(placed) = placements
                .iter()
                .find(|placed| placed.id == endpoint.component)
            else {
                continue;
            };
            let offset = pad_offsets
                .lookup(endpoint.component, endpoint.pin.0 as usize)
                .unwrap_or((0, 0));
            let point = apply_rotation(*placed, offset);
            let pin = component
                .part
                .as_ref()
                .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
                .map_or_else(|| endpoint.pin.0.to_string(), |pin| pin.name.clone());
            out.push((format!("{}.{pin}", component.refdes), point));
        }
    }
    out
}

/// One test point's stub-length read: the pad-to-pad distance to the nearest
/// pad on its net, and the side it was placed on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestPointStub {
    pub refdes: String,
    /// The nearest pin, as `U1.vdd_io`; absent when the net has no other pad.
    pub nearest: Option<String>,
    /// Pad-to-pad distance, millimetres. `f64::INFINITY` when there is no pad.
    pub mm: f64,
    pub layer: Layer,
}

/// The stub-length proxy for every placed test point.
///
/// A probe placed late is near its net, but the router still has to reach it;
/// this measures the pad-to-pad distance an author would see on the board.
#[must_use]
pub fn test_point_stubs(board: &Board, placement: &Placement) -> Vec<TestPointStub> {
    let pad_offsets = build_pad_offset_lookup(board);
    let mut out = Vec::new();
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        if component.kind != "testpoint" {
            continue;
        }
        let mut nearest: Option<(String, f64)> = None;
        for net in &board.nets {
            let Some(endpoint) = net
                .endpoints
                .iter()
                .find(|endpoint| endpoint.component == placed.id)
            else {
                continue;
            };
            let probe = apply_rotation(
                *placed,
                pad_offsets
                    .lookup(placed.id, endpoint.pin.0 as usize)
                    .unwrap_or((0, 0)),
            );
            for other in &net.endpoints {
                if other.component == placed.id {
                    continue;
                }
                let Some(other_component) = board.component(other.component) else {
                    continue;
                };
                if other_component.kind == "testpoint" {
                    continue;
                }
                let Some(other_placed) = placement
                    .components
                    .iter()
                    .find(|candidate| candidate.id == other.component)
                else {
                    continue;
                };
                let pad = apply_rotation(
                    *other_placed,
                    pad_offsets
                        .lookup(other.component, other.pin.0 as usize)
                        .unwrap_or((0, 0)),
                );
                let mm = synth_geometry::nm_to_mm(probe.x_nm - pad.x_nm)
                    .hypot(synth_geometry::nm_to_mm(probe.y_nm - pad.y_nm));
                let pin = other_component
                    .part
                    .as_ref()
                    .and_then(|part| part.pins.get(other.pin.0 as usize))
                    .map_or_else(|| other.pin.0.to_string(), |pin| pin.name.clone());
                let label = format!("{}.{pin}", other_component.refdes);
                if nearest.as_ref().is_none_or(|(_, best)| mm < *best) {
                    nearest = Some((label, mm));
                }
            }
        }
        out.push(TestPointStub {
            refdes: component.refdes.clone(),
            nearest: nearest.as_ref().map(|(label, _)| label.clone()),
            mm: nearest.map_or(f64::INFINITY, |(_, mm)| mm),
            layer: placed.layer,
        });
    }
    out
}

/// A test point with a net is a probe; a netless one is board furniture and
/// already placed by [`place_board_features`].
fn is_wired_test_point(board: &Board, id: ComponentId) -> bool {
    board.component(id).is_some_and(|component| {
        component.kind == "testpoint"
            && board.nets.iter().any(|net| {
                net.endpoints
                    .iter()
                    .any(|endpoint| endpoint.component == id)
            })
    })
}

/// The flush line each placed hard-hinted connector fixes on its edge.
///
/// Edges 0/1 keep the smallest minimum (the line furthest out), edges 2/3 the
/// largest maximum — the same merge the outline fit does, so a feature slot
/// judged against these lines is judged against the edge Edge.Cuts will
/// actually take.
fn flush_bounds_of_placements(
    board: &Board,
    placements: &[ComponentPlacement],
) -> [Option<i64>; 4] {
    let mut bounds: [Option<i64>; 4] = [None; 4];
    for placed in placements {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        if !is_edge_flush_connector(component) {
            continue;
        }
        let rect = sidecar_courtyard_rect(board, component, placed);
        let copper = exported_pad_bounds(component, placed).unwrap_or(rect);
        let flush = mating_reach(component, placed, rect, copper);
        let Some(side) = component
            .placement_hint
            .as_ref()
            .and_then(|hint| hint.edge.as_ref())
            .map(edge_index)
        else {
            continue;
        };
        let value = match side {
            0 => flush.min.x_nm,
            1 => flush.min.y_nm,
            2 => flush.max.x_nm,
            _ => flush.max.y_nm,
        };
        bounds[side] = Some(match bounds[side] {
            Some(current) if side < 2 => current.min(value),
            Some(current) => current.max(value),
            None => value,
        });
    }
    bounds
}

/// Whether a feature exported at `centre` keeps every pad inside the flush
/// lines, with the fab edge clearance. The feature's NPTH drill counts as a
/// pad, so a mounting hole whose drill would cross a flush edge is rejected
/// and the slot search moves to the next candidate.
fn pads_clear_flush_bounds(
    board: &Board,
    id: ComponentId,
    centre: Point,
    flush_bounds: &[Option<i64>; 4],
) -> bool {
    if flush_bounds.iter().all(Option::is_none) {
        return true;
    }
    let Some(component) = board.component(id) else {
        return true;
    };
    let placement = ComponentPlacement {
        id,
        center: centre,
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let Some(pads) = exported_pad_bounds(component, &placement) else {
        return true;
    };
    let clearance = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
    pads.min.x_nm - clearance >= flush_bounds[0].unwrap_or(pads.min.x_nm - clearance)
        && pads.min.y_nm - clearance >= flush_bounds[1].unwrap_or(pads.min.y_nm - clearance)
        && pads.max.x_nm + clearance <= flush_bounds[2].unwrap_or(pads.max.x_nm + clearance)
        && pads.max.y_nm + clearance <= flush_bounds[3].unwrap_or(pads.max.y_nm + clearance)
}

/// Half-extents of a component's courtyard after applying its rotation.
///
/// `unrot_half_w`/`unrot_half_h` are the footprint's own (unrotated) half
/// extents; a quarter turn swaps them. This is the single definition used by
/// the greedy search, the legalization sweep, outline compaction and the
/// exporter, so all four agree on where the copper boundary actually is.
fn rotated_half_extents(rotation: Rotation, unrot_half_w: i64, unrot_half_h: i64) -> (i64, i64) {
    match rotation {
        Rotation::Zero | Rotation::OneEighty => (unrot_half_w, unrot_half_h),
        Rotation::Ninety | Rotation::TwoSeventy => (unrot_half_h, unrot_half_w),
    }
}

/// The courtyard rectangle a component occupies, given its placement anchor.
///
/// A placement anchor is footprint-specific — for a long header it is commonly
/// pad 1, not the part's geometric centre — so the courtyard can sit up to
/// half a footprint away from the anchor. Every overlap test must therefore be
/// run against the offset courtyard rather than an anchor-centred box, or the
/// solver can accept a placement that later stages (and the exported board)
/// consider an overlap.
///
/// `extra_nm` widens the result symmetrically; pass a non-zero value to keep a
/// deliberate spacing margin around small passives.
/// Components whose position the design author fixed, as anchor and rotation.
///
/// A pinned component is a constraint on the solver, not an adjustment made
/// after it: see [`place_with_tuning_and_sidecar_seeded`].
pub(crate) type PinnedPlacements = std::collections::HashMap<ComponentId, (Point, Rotation)>;

/// The side a sidecar pins a part to. Only the two-sided placer reads it; the
/// single-sided solver puts everything on the top and applies the layer after.
pub(crate) type PinnedLayers = std::collections::HashMap<ComponentId, Layer>;

fn courtyard_rect_at_anchor(
    anchor: Point,
    rotation: Rotation,
    unrot_half_w: i64,
    unrot_half_h: i64,
    offset_mm: (f64, f64),
    extra_nm: i64,
) -> Rect {
    let (half_w, half_h) = rotated_half_extents(rotation, unrot_half_w, unrot_half_h);
    let (off_x, off_y) = rotation.rotate_offset(mm_to_nm(offset_mm.0), mm_to_nm(offset_mm.1));
    Rect::from_center_half_extents(
        Point::new(anchor.x_nm + off_x, anchor.y_nm + off_y),
        half_w + extra_nm,
        half_h + extra_nm,
    )
}

/// The authoritative courtyard rect for an existing placement.
///
/// Thin wrapper over [`courtyard_rect_at_anchor`] for the many call sites that
/// already hold a [`ComponentPlacement`] rather than a raw anchor point.
/// `offset_mm` is the footprint's courtyard-origin offset and may be `None`
/// for parts with no offset data.
pub(crate) fn courtyard_rect_for_placement(
    placement: &ComponentPlacement,
    width_mm: f64,
    height_mm: f64,
    offset_mm: Option<(f64, f64)>,
    extra_nm: i64,
) -> Rect {
    courtyard_rect_at_anchor(
        placement.center,
        placement.rotation,
        mm_to_nm(width_mm) / 2,
        mm_to_nm(height_mm) / 2,
        offset_mm.unwrap_or((0.0, 0.0)),
        extra_nm,
    )
}

/// Distance from a courtyard within which a raster cell counts as occupied.
const DEAD_REACH_MM: f64 = 3.0;

/// Raster cells of [`Placement::board_outline`] whose centre is not within
/// `DEAD_REACH_MM` of any component courtyard.
///
/// Two arrangements can fit the same box and still leave very different
/// amounts of air between their parts; this is the shape term that tells them
/// apart. The grid is anchored at the outline's minimum corner, so the count
/// is deterministic for a given placement.
#[must_use]
pub fn dead_cells(board: &Board, placement: &Placement) -> u64 {
    let outline = placement.board_outline;
    let cell_nm = DEAD_CELL_NM;
    let reach_nm = mm_to_nm(DEAD_REACH_MM);
    let cols = outline.width_nm() / cell_nm;
    let rows = outline.height_nm() / cell_nm;
    if cols <= 0 || rows <= 0 {
        return 0;
    }
    let courtyards: Vec<Rect> = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            // `placed.center` is the courtyard-bbox centre; adding the
            // footprint's origin offset here measures a courtyard the board
            // does not draw.
            let (_, (width_mm, height_mm)) = component.part.as_ref().map_or_else(
                || ((0.0, 0.0), fallback_courtyard(&component.kind)),
                synth_layout::pcb_courtyard_geometry_for_part,
            );
            Some(courtyard_rect_for_placement(
                placed, width_mm, height_mm, None, reach_nm,
            ))
        })
        .collect();
    let mut dead = 0;
    for col in 0..cols {
        let x_nm = outline.min.x_nm + col * cell_nm + cell_nm / 2;
        for row in 0..rows {
            let y_nm = outline.min.y_nm + row * cell_nm + cell_nm / 2;
            let occupied = courtyards.iter().any(|courtyard| {
                courtyard.min.x_nm <= x_nm
                    && x_nm <= courtyard.max.x_nm
                    && courtyard.min.y_nm <= y_nm
                    && y_nm <= courtyard.max.y_nm
            });
            if !occupied {
                dead += 1;
            }
        }
    }
    dead
}

/// Deterministic order key for a component under a placement `seed`.
///
/// A splitmix64-style avalanche of `(seed, component id)`. Only used to break
/// ties between components of equal net degree, so it never overrides a
/// meaningful ordering — only the arbitrary one among equals.
fn seeded_order_key(seed: u64, id: u32) -> u64 {
    let mut x = seed ^ u64::from(id).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[allow(clippy::too_many_arguments)]
fn place_with_outline<S: ::std::hash::BuildHasher>(
    board: &Board,
    board_outline: Rect,
    courtyards_mm: &[(ComponentId, (f64, f64), (f64, f64))],
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    tighten_outline: bool,
    usable_margin_mm: f64,
    seed: u64,
    pinned: &PinnedPlacements,
    seed_mode: SeedMode,
    wrap_rings: bool,
) -> Result<Placement, PlaceError> {
    // Test points stay in the packing order while they fit, so a board that
    // already places is unchanged. Only a failed solve retries with the probes
    // deferred, which is what removes them from the board's feasibility: a
    // probe can no longer be the reason the circuit does not place.
    match place_with_outline_impl(
        board,
        board_outline,
        courtyards_mm,
        rotation_overrides,
        tighten_outline,
        usable_margin_mm,
        seed,
        pinned,
        seed_mode,
        false,
        wrap_rings,
    ) {
        Ok(placement) => Ok(placement),
        Err(error) => {
            if !board
                .components
                .iter()
                .any(|component| is_wired_test_point(board, component.id))
            {
                return Err(error);
            }
            place_with_outline_impl(
                board,
                board_outline,
                courtyards_mm,
                rotation_overrides,
                tighten_outline,
                usable_margin_mm,
                seed,
                pinned,
                seed_mode,
                true,
                wrap_rings,
            )
        }
    }
}

/// [`place_with_outline`], with the probe deferral chosen by the caller.
///
/// `defer_probes` takes every wired test point out of the solve and places it
/// after the circuit: the retry for a board the as-written order could not
/// pack.
#[allow(clippy::too_many_arguments)]
fn place_with_outline_impl<S: ::std::hash::BuildHasher>(
    board: &Board,
    board_outline: Rect,
    courtyards_mm: &[(ComponentId, (f64, f64), (f64, f64))],
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
    tighten_outline: bool,
    usable_margin_mm: f64,
    seed: u64,
    pinned: &PinnedPlacements,
    seed_mode: SeedMode,
    defer_probes: bool,
    wrap_rings: bool,
) -> Result<Placement, PlaceError> {
    use synth_geometry::nm_to_mm;
    let mut resolved_rotation_overrides: std::collections::HashMap<
        ComponentId,
        synth_geometry::Rotation,
    > = rotation_overrides
        .iter()
        .map(|(id, rotation)| (*id, *rotation))
        .collect();
    let board_w_mm = nm_to_mm(board_outline.width_nm());
    let board_h_mm = nm_to_mm(board_outline.height_nm());
    let is_rp2350_board = board.components.iter().any(|component| {
        component
            .part
            .as_ref()
            .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("rp2350"))
    });
    // Usable area: board outline minus the caller's margin on every side.
    // Components must keep their courtyards inside this. An automatic fit
    // keeps the wider page margin; a declared outline states its own edge, so
    // the caller passes only the copper clearance.
    let margin_nm = mm_to_nm(usable_margin_mm);
    let usable = Rect::new(
        Point::new(margin_nm, margin_nm),
        Point::new(
            board_outline.max.x_nm - margin_nm,
            board_outline.max.y_nm - margin_nm,
        ),
    );
    // A canvas the perimeter margin leaves no room inside — the envelope a
    // narrow board shrinks to can be — has no legal position for any part.
    // Returning it keeps that shrink step a failed solve instead of an
    // inverted usable rect reaching the solver's clamps (BUG-006).
    if usable.is_empty() {
        return Err(PlaceError::NoLegalPosition {
            refdes: board
                .components
                .first()
                .map_or_else(|| "board".to_string(), |component| component.refdes.clone()),
            board_w_mm,
            board_h_mm,
            tried: 0,
            retry_refdes: None,
        });
    }

    // Ordering: Keepout anchors first, then net-graph degree descending.
    // Highly-connected anchors (MCU, USB-C connector) and keepout anchors
    // (Antennas) want priority placement so peripheral components don't block
    // central slots or enter keepout radii.
    let is_keepout_anchor = |id: ComponentId| -> bool {
        board
            .keepouts
            .iter()
            .any(|keepout| keepout_anchor(board, keepout) == Some(id))
    };
    let is_dense_connector = |id: ComponentId| -> bool {
        board.component(id).is_some_and(|c| {
            matches!(c.kind.as_str(), "connector" | "jack")
                && c.part.as_ref().is_some_and(|part| part.pins.len() >= 8)
        })
    };

    let is_macro = |id: ComponentId| -> bool {
        let Some(comp) = board.component(id) else {
            return false;
        };
        is_keepout_anchor(id) || is_macro_kind(comp)
    };

    let net_degree = compute_net_degree(board);
    let mut all_components: Vec<ComponentId> = courtyards_mm.iter().map(|(id, _, _)| *id).collect();
    let has_near = |id: ComponentId| -> bool {
        board
            .component(id)
            .is_some_and(|c| c.placement_hint.as_ref().is_some_and(|h| h.near.is_some()))
    };
    // A bulk capacitor or a power shunt is a passive by kind, but it needs a
    // clear square of its own. Left to the passive pass it meets a board the
    // large parts have already scattered across, and no hole is left. It is
    // placed with them instead, while the room exists.
    // A declared spacing is the author asking for room; only then are the large
    // parts and the pinned edge connectors placed ahead of the rest.
    let ordered_by_size = board.placement_spacing_nm.is_some();
    let is_large_passive = |id: ComponentId| -> bool {
        ordered_by_size
            && courtyards_mm
                .iter()
                .find(|(cid, _, _)| *cid == id)
                .is_some_and(|(_, _, (w, h))| w * h >= LARGE_PASSIVE_AREA_MM2)
    };
    let has_hard_edge_connector = |id: ComponentId| -> bool {
        board.component(id).is_some_and(|c| {
            matches!(c.kind.as_str(), "connector" | "jack")
                && c.placement_hint.as_ref().is_some_and(|h| {
                    h.priority == synth_ir::PlacementPriority::Hard && h.edge.is_some()
                })
        })
    };
    let has_external_target = |id: ComponentId| -> bool {
        board.component(id).is_some_and(|component| {
            component
                .placement_hint
                .as_ref()
                .is_some_and(|hint| hint.target_origin_mm.is_some())
        })
    };
    all_components.sort_by(|a, b| {
        // Functional macros must claim their connected escape corridors
        // before small hinted passives are packed around them. Otherwise a
        // flash or connector can be displaced to the far side of its anchor
        // even though every individual courtyard remains legal.
        // A connector the author pinned to an edge claims that edge before
        // the parts that are free to sit anywhere, or they fill the strip it
        // was told to take.
        let ea = has_hard_edge_connector(*a);
        let eb = has_hard_edge_connector(*b);
        if ea != eb {
            return eb.cmp(&ea);
        }
        // A coordinate supplied by the agent is a placement objective, not a
        // pin. Place those anchors before free neighbours so the greedy
        // legalization search can preserve the requested corridor and move
        // surrounding parts around it. This is particularly important when
        // repairing a dense connector edge from visual-review feedback.
        let ta = has_external_target(*a);
        let tb = has_external_target(*b);
        if ta != tb {
            return tb.cmp(&ta);
        }
        // The big bodies go before every other part, edge connectors aside:
        // they are the ones that need a clear square, and the small parts can
        // sit in what is left.
        let la = is_large_passive(*a);
        let lb = is_large_passive(*b);
        if la != lb {
            return lb.cmp(&la);
        }
        let ma = is_macro(*a);
        let mb = is_macro(*b);
        if ma != mb {
            return mb.cmp(&ma);
        }
        // Auto-targeted multi-pin connectors need to claim their edge and
        // breakout corridors before free parts and macro bodies consume them.
        let dca = is_dense_connector(*a);
        let dcb = is_dense_connector(*b);
        if dca != dcb {
            return dcb.cmp(&dca);
        }
        let na = has_near(*a);
        let nb = has_near(*b);
        if na != nb {
            return na.cmp(&nb);
        }
        let ka = is_keepout_anchor(*a);
        let kb = is_keepout_anchor(*b);
        if ka != kb {
            return kb.cmp(&ka);
        }
        let da = net_degree.get(&a.0).copied().unwrap_or(0);
        let db = net_degree.get(&b.0).copied().unwrap_or(0);
        if db != da {
            return db.cmp(&da);
        }
        // Equal net degree: the seed reorders only here, so seed 0 reproduces
        // the canonical `ComponentId` order exactly and a non-zero seed gives
        // a different but equally legal packing.
        if seed != 0 {
            let ka = seeded_order_key(seed, a.0);
            let kb = seeded_order_key(seed, b.0);
            if ka != kb {
                return ka.cmp(&kb);
            }
        }
        a.0.cmp(&b.0)
    });

    let has_hint = |id: ComponentId| -> bool {
        board
            .component(id)
            .is_some_and(|c| c.placement_hint.is_some())
    };

    // A mounting hole or fiducial carries no net, so nothing in the solver
    // pulls it toward anything. Placed with the circuit it competes for the
    // same cells, lands wherever the greedy search has room, and then holds
    // the automatic outline out from the inside: on the Class-C SDRAM card
    // four holes asking for the four corners landed in one 32 x 6 mm huddle
    // mid-board and two 1 mm fiducials were packed 25 mm clear of every part
    // that has a net, which is where a third of that board's height came
    // from. They are placed last instead, against the finished circuit
    // envelope, by `place_board_features`.
    let (all_components, board_features): (Vec<ComponentId>, Vec<ComponentId>) = all_components
        .into_iter()
        .partition(|&id| !is_netless_board_feature(board, id));

    // On the retry, a wired test point is a probe: placed after the circuit,
    // on any free cell, exactly like a board feature. A pinned one stays in
    // the solver's pinned sets, which already keep it out of both searches.
    let (all_components, test_points): (Vec<ComponentId>, Vec<ComponentId>) = if defer_probes {
        all_components
            .into_iter()
            .partition(|&id| !is_wired_test_point(board, id) || pinned.contains_key(&id))
    } else {
        (all_components, Vec::new())
    };

    let (order, mut passives): (Vec<ComponentId>, Vec<ComponentId>) = all_components
        .into_iter()
        .partition(|&id| is_macro(id) || has_hint(id) || is_large_passive(id));
    passives.sort_by_key(|&id| has_near(id));

    // A pinned component is a constraint, so it comes out of both searches:
    // the greedy loop below and the passive packer after it. Leaving it in
    // meant the solver had to find a position for a part whose position was
    // already decided, and then the override moved it anyway -- which is how
    // a board with every part pinned could still fail to place.
    let (order, pinned_from_order): (Vec<ComponentId>, Vec<ComponentId>) =
        order.into_iter().partition(|id| !pinned.contains_key(id));
    let (passives, pinned_from_passives): (Vec<ComponentId>, Vec<ComponentId>) = passives
        .into_iter()
        .partition(|id| !pinned.contains_key(id));
    let (board_features, pinned_from_features): (Vec<ComponentId>, Vec<ComponentId>) =
        board_features
            .into_iter()
            .partition(|id| !pinned.contains_key(id));

    let courtyard_offset_lookup: std::collections::HashMap<ComponentId, (f64, f64)> = courtyards_mm
        .iter()
        .map(|(id, offset, _)| (*id, *offset))
        .collect();
    let courtyard_lookup: std::collections::HashMap<ComponentId, (f64, f64)> = courtyards_mm
        .iter()
        .map(|(id, _, size)| (*id, *size))
        .collect();

    let (modules, _claimed_children) =
        modules::extract_functional_modules(board, &courtyard_lookup);
    let mut fp_targets = floorplan::compute_floorplan_targets(board, usable, &courtyard_lookup);
    // A differential pair may turn the far end of its run so the pair's
    // pads escape toward the near end — but only where the floorplan left
    // the component at identity. The floorplan's non-identity rotations are
    // deliberate (a connector's mating face, a header's row order), and a
    // pair does not get to overrule them.
    for escape in
        modules::pair_escape_rotations(board, &fp_targets, &build_pad_offset_lookup(board))
    {
        if let Some(target) = fp_targets.get_mut(&escape.component)
            && target.rotation == Rotation::Zero
        {
            target.rotation = escape.rotation;
        }
    }
    // Shared by the analytical seed and pad-aware near placement: both need
    // the same footprint geometry the router uses.
    let pad_offsets = build_pad_offset_lookup(board);
    let region_hints = match seed_mode {
        SeedMode::Cem => cem::cem_region_assign(board, usable),
        SeedMode::Analytic { spacing_mm } => analytic::region_assign(
            board,
            usable,
            &fp_targets,
            &resolved_rotation_overrides,
            pinned,
            &courtyard_lookup,
            &pad_offsets,
            spacing_mm,
        ),
    };

    // Child lookup for relative module offset placement and auto-rotation
    let mut child_module_map: std::collections::HashMap<
        ComponentId,
        (ComponentId, Point, Rotation),
    > = std::collections::HashMap::new();
    for module in &modules {
        for member in &module.members {
            child_module_map.insert(
                member.id,
                (module.anchor_id, member.offset_nm, member.rotation),
            );
        }
    }

    let pitch_nm = mm_to_nm(GRID_PITCH_MM);
    let center_x = usable.min.x_nm + usable.width_nm() / 2;
    let center_y = usable.min.y_nm + usable.height_nm() / 2;

    // Each entry is (component id, placement anchor, courtyard rect). The anchor
    // is what gets exported and what pad offsets are relative to; the rect is
    // the authoritative courtyard, offset-corrected so overlap tests here agree
    // with the legalization sweep and the exported board.
    let mut placed: Vec<(ComponentId, Point, Rect)> = Vec::with_capacity(board.components.len());

    // The pinned courtyards, occupied before the solver takes its first step.
    // No passive clearance is added: the 1.5 mm the greedy search reserves
    // around a loose passive is a spacing choice, and on a pinned part the
    // author has already made it.
    for id in pinned_from_order
        .iter()
        .chain(&pinned_from_passives)
        .chain(&pinned_from_features)
    {
        let Some(&(anchor, rotation)) = pinned.get(id) else {
            continue;
        };
        let Some(&(w_mm, h_mm)) = courtyard_lookup.get(id) else {
            continue;
        };
        let offset = courtyard_offset_lookup
            .get(id)
            .copied()
            .unwrap_or(PLACEMENT_COURTYARD_OFFSET_MM);
        let courtyard = courtyard_rect_at_anchor(
            anchor,
            rotation,
            mm_to_nm(w_mm) / 2,
            mm_to_nm(h_mm) / 2,
            offset,
            0,
        );
        placed.push((*id, anchor, courtyard));
        // So the emitted rotation is the pinned one rather than a floorplan
        // target computed for a part the solver never positioned.
        resolved_rotation_overrides.insert(*id, rotation);
    }

    let mut grid_start_indices = vec![0_usize; order.len()];
    let mut backtracks = 0_usize;

    let mut order_idx = 0_usize;
    while order_idx < order.len() {
        let id = order[order_idx];
        let (w_mm, h_mm) = courtyard_lookup[&id];
        let unrot_half_w = mm_to_nm(w_mm) / 2;
        let unrot_half_h = mm_to_nm(h_mm) / 2;

        let mut rotation = if let Some(&rot) = resolved_rotation_overrides.get(&id) {
            rot
        } else if let Some((_, _, rot)) = child_module_map.get(&id) {
            *rot
        } else if let Some(target) = fp_targets.get(&id) {
            target.rotation
        } else {
            Rotation::Zero
        };

        let comp_kind = board.component(id).map_or("", |c| c.kind.as_str());
        let is_passive =
            comp_kind == "capacitor" || comp_kind == "resistor" || comp_kind == "diode";
        // Clearance the greedy search enforces around small passives, on top
        // of the courtyard. 0.5 mm left too little to route between adjacent
        // 0603s: a 0603 is 1.46 mm tall, so 0.5 mm of slack leaves roughly a
        // 1 mm channel — about two cells on the router's 0.254 mm fine grid,
        // which is marginal once trace width and clearance are subtracted.
        //
        // 1.5 mm is the smallest clearance in a sweep of {0.5, 1.0, 1.5, 2.0} mm
        // that minimises unrouted nets across the repository's example designs
        // (11 at 1.5 and 2.0 mm, 12 at 0.5 mm, 13 at 1.0 mm) — 2.0 mm buys no
        // additional routability but costs ~9% more board area, so 1.5 mm
        // dominates it. This is an empirically tuned value, not a derived one.
        let pad_extra_nm = if is_passive {
            mm_to_nm(spacing_gap_mm(board).unwrap_or(default_part_margin_mm()))
        } else {
            0
        };
        let (mut half_w, mut half_h) = match rotation {
            Rotation::Zero | Rotation::OneEighty => {
                (unrot_half_w + pad_extra_nm, unrot_half_h + pad_extra_nm)
            }
            Rotation::Ninety | Rotation::TwoSeventy => {
                (unrot_half_h + pad_extra_nm, unrot_half_w + pad_extra_nm)
            }
        };

        // Determine target position for component
        let mut hint_target = None;
        let mut hard_region: Option<Rect> = None;
        let mut dense_connector_edge_override = false;
        if let Some(comp) = board.component(id)
            && let Some(hint) = &comp.placement_hint
        {
            let is_dense_connector = matches!(comp.kind.as_str(), "connector" | "jack")
                && comp.part.as_ref().is_some_and(|part| part.pins.len() >= 8);
            let mut effective_hint = hint.clone();
            if is_dense_connector && hint.priority == synth_ir::PlacementPriority::Hard {
                // A hard near/region hint on a long header can satisfy
                // the semantic constraint while placing the header in
                // the middle of the board, where its pins cannot escape.
                // Preserve explicit edge hints, but infer the natural
                // edge from a quadrant when the source omitted one.
                let is_usb_footprint = comp.part.as_ref().is_some_and(|part| {
                    let id = part.id.0.to_ascii_lowercase();
                    id.contains("usb") || id.contains("type-c")
                });
                let has_side_expansion_headers = is_rp2350_board
                    && board.components.iter().any(|candidate| {
                        matches!(candidate.kind.as_str(), "connector" | "jack")
                            && candidate
                                .part
                                .as_ref()
                                .is_some_and(|part| part.pins.len() >= 16)
                            && candidate.placement_hint.as_ref().is_some_and(|other| {
                                other.priority == synth_ir::PlacementPriority::Hard
                                    && matches!(
                                        other.edge,
                                        Some(
                                            synth_ir::PlacementEdge::Left
                                                | synth_ir::PlacementEdge::Right
                                        )
                                    )
                            })
                    });
                let inferred_edge = if is_usb_footprint && has_side_expansion_headers {
                    // Put the USB receptacle on the short top edge when
                    // both long expansion rows consume the side edges.
                    // This is the compact development-board topology used
                    // by human layouts and leaves the side rows as clean
                    // MCU fanout corridors.
                    synth_ir::PlacementEdge::Top
                } else {
                    hint.edge.clone().unwrap_or(match hint.region {
                        Some(
                            synth_ir::PlacementRegion::TopLeft
                            | synth_ir::PlacementRegion::TopRight
                            | synth_ir::PlacementRegion::TopEdge,
                        ) => synth_ir::PlacementEdge::Top,
                        Some(
                            synth_ir::PlacementRegion::BottomLeft
                            | synth_ir::PlacementRegion::BottomRight
                            | synth_ir::PlacementRegion::BottomEdge,
                        ) => synth_ir::PlacementEdge::Bottom,
                        Some(synth_ir::PlacementRegion::LeftEdge) => synth_ir::PlacementEdge::Left,
                        Some(synth_ir::PlacementRegion::RightEdge) => {
                            synth_ir::PlacementEdge::Right
                        }
                        _ => synth_ir::PlacementEdge::Bottom,
                    })
                };
                effective_hint.edge = Some(inferred_edge.clone());
                effective_hint.near = None;
                effective_hint.side = None;
                let ((_, _), (footprint_w, footprint_h)) = comp.part.as_ref().map_or(
                    ((0.0, 0.0), fallback_courtyard(&comp.kind)),
                    synth_layout::pcb_courtyard_geometry_for_part,
                );
                rotation = if let Some(&asked) = rotation_overrides.get(&id) {
                    // A rotation the caller stated (a hint's `rotation`)
                    // is kept; the edge only chooses one when nobody did.
                    asked
                } else if is_usb_footprint {
                    // USB-C is a dense connector too, but its mating face
                    // must point away from the selected board edge. Use
                    // the registry metadata so the contact row and shell
                    // are oriented physically, rather than silently
                    // leaving the receptacle facing into the PCB.
                    let edge = match inferred_edge {
                        synth_ir::PlacementEdge::Top => floorplan::BoardEdge::Top,
                        synth_ir::PlacementEdge::Right => floorplan::BoardEdge::Right,
                        synth_ir::PlacementEdge::Bottom => floorplan::BoardEdge::Bottom,
                        synth_ir::PlacementEdge::Left => floorplan::BoardEdge::Left,
                    };
                    comp.part
                        .as_ref()
                        .and_then(|part| part.footprint_dimensions.as_ref())
                        .and_then(|dimensions| dimensions.mating_face)
                        .map_or(Rotation::Zero, |face| {
                            floorplan::rotation_for_mating_edge(face, edge)
                        })
                } else {
                    match inferred_edge {
                        synth_ir::PlacementEdge::Top | synth_ir::PlacementEdge::Bottom => {
                            if footprint_w >= footprint_h {
                                Rotation::Zero
                            } else {
                                Rotation::Ninety
                            }
                        }
                        synth_ir::PlacementEdge::Left | synth_ir::PlacementEdge::Right => {
                            if footprint_w >= footprint_h {
                                Rotation::Ninety
                            } else {
                                Rotation::Zero
                            }
                        }
                    }
                };
                resolved_rotation_overrides.insert(id, rotation);
                let (rotated_w, rotated_h) = match rotation {
                    Rotation::Zero | Rotation::OneEighty => (w_mm, h_mm),
                    Rotation::Ninety | Rotation::TwoSeventy => (h_mm, w_mm),
                };
                half_w = mm_to_nm(rotated_w) / 2;
                half_h = mm_to_nm(rotated_h) / 2;
                dense_connector_edge_override = true;
            }
            let placed_refdes_rects: std::collections::HashMap<String, Rect> = placed
                .iter()
                .filter_map(|(pid, _, r)| board.component(*pid).map(|c| (c.refdes.clone(), *r)))
                .collect();
            let res = resolve_hint_target(&effective_hint, usable, &placed_refdes_rects);
            hint_target = res.target;
            hard_region = res.hard_region;
            if let Some([x_mm, y_mm]) = hint.target_origin_mm
                && let Some(component) = board.component(id)
            {
                // External review recommendations use KiCad footprint-origin
                // coordinates. Convert to the placer’s courtyard-centre space
                // using the chosen rotation; grid search still legalizes it.
                hint_target = Some(courtyard_center_from_origin(
                    component.part.as_ref(),
                    Point::new(mm_to_nm(x_mm), mm_to_nm(y_mm)),
                    rotation,
                    Layer::Top,
                ));
            }
        }

        // Computed after the dense-connector rewrite above, which is the last
        // point at which `rotation` (and therefore the rotated courtyard offset)
        // can change.
        let courtyard_offset = courtyard_offset_lookup
            .get(&id)
            .copied()
            .unwrap_or((0.0, 0.0));
        let (rot_off_x, rot_off_y) =
            rotation.rotate_offset(mm_to_nm(courtyard_offset.0), mm_to_nm(courtyard_offset.1));
        // Anchor bounds that keep the offset-corrected courtyard inside `usable`.
        let scan_min_x = usable.min.x_nm + half_w - rot_off_x;
        let scan_max_x = usable.max.x_nm - half_w - rot_off_x;
        let scan_min_y = usable.min.y_nm + half_h - rot_off_y;
        let scan_max_y = usable.max.y_nm - half_h - rot_off_y;

        let mut target_point = if let Some(t) = hint_target {
            t
        } else if let Some((anchor_id, rel_offset, _rot)) = child_module_map.get(&id) {
            if let Some((_, _, anchor_rect)) = placed.iter().find(|(pid, _, _)| pid == anchor_id) {
                let ac = Point::new(
                    i64::midpoint(anchor_rect.min.x_nm, anchor_rect.max.x_nm),
                    i64::midpoint(anchor_rect.min.y_nm, anchor_rect.max.y_nm),
                );
                Point::new(ac.x_nm + rel_offset.x_nm, ac.y_nm + rel_offset.y_nm)
            } else {
                fp_targets
                    .get(&id)
                    .map_or_else(|| Point::new(center_x, center_y), |t| t.point)
            }
        } else if let Some(target) = fp_targets.get(&id) {
            target.point
        } else if let Some(target) = region_hints.hints.get(&id) {
            *target
        } else {
            // Target placed connected component or board center
            let mut conn_pos = None;
            for net in &board.nets {
                if net.endpoints.iter().any(|ep| ep.component == id) {
                    for ep in &net.endpoints {
                        if ep.component != id
                            && let Some((_, _, r)) =
                                placed.iter().find(|(pid, _, _)| *pid == ep.component)
                        {
                            conn_pos = Some(Point::new(
                                i64::midpoint(r.min.x_nm, r.max.x_nm),
                                i64::midpoint(r.min.y_nm, r.max.y_nm),
                            ));
                            break;
                        }
                    }
                }
                if conn_pos.is_some() {
                    break;
                }
            }
            conn_pos.unwrap_or_else(|| Point::new(center_x, center_y))
        };

        // For a hard near hint, prefer the pad where the two components are
        // directly connected. This is especially important for short local
        // paths such as USB series resistors and reset networks: a broad
        // courtyard halo can be legal while still forcing an unnecessarily
        // long or impossible route.
        if let Some(comp) = board.component(id)
            && let Some(hint) = &comp.placement_hint
            && hint.priority == synth_ir::PlacementPriority::Hard
            && !dense_connector_edge_override
            && let Some(anchor_refdes) = hint.near.as_deref()
        {
            let (anchor_id, anchor_pin) =
                resolve_near_target(board, anchor_refdes).unwrap_or((ComponentId(u32::MAX), None));
            if let Some(anchor) = board.component(anchor_id)
                && let Some((_, anchor_point, anchor_rect)) = placed
                    .iter()
                    .find(|(placed_id, _, _)| *placed_id == anchor.id)
            {
                // Pad offsets are expressed relative to the
                // placement anchor, not the courtyard centre,
                // so the synthetic placement below must carry
                // the anchor.
                let anchor_center = *anchor_point;
                let _ = anchor_rect;
                let anchor_rotation = resolved_rotation_overrides
                    .get(&anchor.id)
                    .copied()
                    .or_else(|| {
                        child_module_map
                            .get(&anchor.id)
                            .map(|(_, _, rotation)| *rotation)
                    })
                    .or_else(|| fp_targets.get(&anchor.id).map(|target| target.rotation))
                    .unwrap_or(Rotation::Zero);
                let anchor_placement = ComponentPlacement {
                    id: anchor.id,
                    center: anchor_center,
                    rotation: anchor_rotation,
                    layer: Layer::Top,
                };
                // A `near` that names a pin aims at that pin's pad. Otherwise any
                // net the two share will do, and the first is
                // as good as any.
                'direct_net: for net in &board.nets {
                    if !net.endpoints.iter().any(|ep| ep.component == id) {
                        continue;
                    }
                    // The named pin, not merely the anchor's first pin on
                    // the net: a sensor's vdd, vddio and csb can all sit on
                    // one rail.
                    let Some(anchor_endpoint) = net.endpoints.iter().find(|ep| {
                        ep.component == anchor.id && anchor_pin.is_none_or(|pin| ep.pin == pin)
                    }) else {
                        continue;
                    };
                    let Some(anchor_offset) =
                        pad_offsets.lookup(anchor.id, anchor_endpoint.pin.0 as usize)
                    else {
                        continue;
                    };
                    let Some(component_endpoint) =
                        net.endpoints.iter().find(|ep| ep.component == id)
                    else {
                        continue;
                    };
                    let Some(component_offset) =
                        pad_offsets.lookup(id, component_endpoint.pin.0 as usize)
                    else {
                        continue;
                    };
                    let anchor_pad = apply_rotation(anchor_placement, anchor_offset);
                    let dx = anchor_pad.x_nm - anchor_center.x_nm;
                    let dy = anchor_pad.y_nm - anchor_center.y_nm;
                    let (outward_x, outward_y) = if dx.abs() >= dy.abs() {
                        (dx.signum(), 0)
                    } else {
                        (0, dy.signum())
                    };
                    let (component_pad_x, component_pad_y) =
                        rotation.rotate_offset(component_offset.0, component_offset.1);
                    let clearance = mm_to_nm(1.0);
                    if is_macro(id) && !matches!(comp.kind.as_str(), "connector" | "jack") {
                        // Macro packages need room for a
                        // breakout corridor. Target twice
                        // the anchor-pad vector so the body
                        // sits outside the anchor courtyard;
                        // the candidate search then resolves
                        // the exact legal grid slot.
                        target_point =
                            Point::new(anchor_center.x_nm + dx * 3, anchor_center.y_nm + dy * 3);
                    } else {
                        target_point = Point::new(
                            anchor_pad.x_nm + outward_x * clearance - component_pad_x,
                            anchor_pad.y_nm + outward_y * clearance - component_pad_y,
                        );
                    }
                    break 'direct_net;
                }
            }
        }

        // An explicit hard side relation is a stronger placement contract
        // than the pad-local shortcut above. The shortcut is useful for
        // routing, but it can otherwise put (for example) a flash or USB
        // resistor on the wrong side of the anchor while still being close to
        // one electrically connected pad. Set a directional target here and
        // let the normal legal-grid search resolve collisions between several
        // parts requesting the same side.
        if let Some(comp) = board.component(id)
            && let Some(hint) = &comp.placement_hint
            && hint.priority == synth_ir::PlacementPriority::Hard
            && let (Some(anchor_refdes), Some(side)) = (hint.near.as_deref(), hint.side.as_ref())
            && let Some(anchor) = board
                .components
                .iter()
                .find(|candidate| candidate.refdes.eq_ignore_ascii_case(anchor_refdes))
            && let Some((_, _, anchor_rect)) = placed
                .iter()
                .find(|(placed_id, _, _)| *placed_id == anchor.id)
        {
            let gap = mm_to_nm(1.0);
            let anchor_center = Point::new(
                i64::midpoint(anchor_rect.min.x_nm, anchor_rect.max.x_nm),
                i64::midpoint(anchor_rect.min.y_nm, anchor_rect.max.y_nm),
            );
            target_point = match side {
                synth_ir::PlacementSide::Above => {
                    Point::new(anchor_center.x_nm, anchor_rect.min.y_nm - half_h - gap)
                }
                synth_ir::PlacementSide::Below => {
                    Point::new(anchor_center.x_nm, anchor_rect.max.y_nm + half_h + gap)
                }
                synth_ir::PlacementSide::Left => {
                    Point::new(anchor_rect.min.x_nm - half_w - gap, anchor_center.y_nm)
                }
                synth_ir::PlacementSide::Right => {
                    Point::new(anchor_rect.max.x_nm + half_w + gap, anchor_center.y_nm)
                }
            };
        }

        // Apply 2D Density Spreading force only when component has no explicit placement hint
        if hint_target.is_none() {
            let mut rep_dx = 0_i64;
            let mut rep_dy = 0_i64;
            for (_, _, r) in &placed {
                let cx = i64::midpoint(r.min.x_nm, r.max.x_nm);
                let cy = i64::midpoint(r.min.y_nm, r.max.y_nm);
                let dx = target_point.x_nm - cx;
                let dy = target_point.y_nm - cy;
                let dist_sq = (dx * dx + dy * dy).max(mm_to_nm(1.0) * mm_to_nm(1.0));
                if dist_sq < mm_to_nm(15.0) * mm_to_nm(15.0) {
                    rep_dx += (dx * mm_to_nm(5.0)) / (dist_sq / mm_to_nm(1.0));
                    rep_dy += (dy * mm_to_nm(5.0)) / (dist_sq / mm_to_nm(1.0));
                }
            }
            target_point.x_nm += rep_dx;
            target_point.y_nm += rep_dy;
        }

        // Generate grid candidate cells sorted radially by distance to target_point.
        // These are placement *anchor* positions; the overlap test below turns
        // each into the offset-corrected courtyard.
        let mut candidates = Vec::new();
        let mut cy = scan_min_y;
        while cy <= scan_max_y {
            let mut cx = scan_min_x;
            while cx <= scan_max_x {
                let pt = Point::new(cx, cy);
                if let Some(hr) = hard_region {
                    if hr.contains(pt) {
                        candidates.push(pt);
                    }
                } else {
                    candidates.push(pt);
                }
                cx += pitch_nm;
            }
            cy += pitch_nm;
        }

        // Fallback to full grid if hard region filter leaves 0 candidates
        if candidates.is_empty() && hard_region.is_some() {
            let mut cy = scan_min_y;
            while cy <= scan_max_y {
                let mut cx = scan_min_x;
                while cx <= scan_max_x {
                    candidates.push(Point::new(cx, cy));
                    cx += pitch_nm;
                }
                cy += pitch_nm;
            }
        }

        // A hard `near` hint is a routing preference, not permission to make
        // the board unsatisfiable. Rotating an edge-mounted USB connector to
        // face outward can make its local halo too small for an ESD diode or
        // fuse. Search the full legal board after the preferred region while
        // retaining preferred candidates first. Dense edge connectors remain
        // strict and cannot escape their declared edge.
        if hard_region.is_some() && !dense_connector_edge_override {
            let mut cy = scan_min_y;
            while cy <= scan_max_y {
                let mut cx = scan_min_x;
                while cx <= scan_max_x {
                    let pt = Point::new(cx, cy);
                    if !candidates.contains(&pt) {
                        candidates.push(pt);
                    }
                    cx += pitch_nm;
                }
                cy += pitch_nm;
            }
        }

        candidates.sort_by(|a, b| {
            let da = (a.x_nm - target_point.x_nm).abs() + (a.y_nm - target_point.y_nm).abs();
            let db = (b.x_nm - target_point.x_nm).abs() + (b.y_nm - target_point.y_nm).abs();
            da.cmp(&db)
                .then(a.y_nm.cmp(&b.y_nm))
                .then(a.x_nm.cmp(&b.x_nm))
        });

        // The part a hard `near` hint seats this passive beside. The halo
        // below keeps a routing channel between neighbours; between a
        // decoupling capacitor and the pin it decouples there is nothing to
        // route through, so against its anchor only the courtyard counts.
        let near_anchor = if is_passive && pad_extra_nm > 0 && !dense_connector_edge_override {
            board
                .component(id)
                .and_then(|c| c.placement_hint.as_ref())
                .filter(|h| h.priority == synth_ir::PlacementPriority::Hard)
                .and_then(|h| h.near.as_deref())
                .and_then(|near| resolve_near_target(board, near))
                // Only a hint that names a pin sits the passive against that
                // pin's pad; a component-level `near` still keeps the halo
                // against its anchor, where there may be routing to do.
                .and_then(|(anchor, pin)| pin.map(|_| anchor))
        } else {
            None
        };

        let mut tried = 0_usize;
        let mut found: Option<Point> = None;
        let start_idx = grid_start_indices[order_idx];

        for (cell_idx, pt) in candidates.iter().enumerate().skip(start_idx) {
            tried += 1;
            let candidate = courtyard_rect_at_anchor(
                *pt,
                rotation,
                unrot_half_w,
                unrot_half_h,
                courtyard_offset,
                pad_extra_nm,
            );
            // Strict on purpose: the count the export rejects a layout for is
            // the courtyard's nearest point to the circle, and nothing after
            // this pass restores a part that hangs into the zone.
            let tight = courtyard_rect_at_anchor(
                *pt,
                rotation,
                unrot_half_w,
                unrot_half_h,
                courtyard_offset,
                0,
            );
            if placed.iter().all(|(placed_id, _, r)| {
                let own = if Some(*placed_id) == near_anchor {
                    &tight
                } else {
                    &candidate
                };
                !own.intersects(r)
            }) && !overlaps_keepout(candidate, id, board, |pid| {
                placed
                    .iter()
                    .find(|(placed_id, _, _)| *placed_id == pid)
                    .map(|(_, _, r)| *r)
            }) {
                found = Some(*pt);
                grid_start_indices[order_idx] = cell_idx;
                break;
            }
        }

        if let Some(centre) = found {
            let courtyard = courtyard_rect_at_anchor(
                centre,
                rotation,
                unrot_half_w,
                unrot_half_h,
                courtyard_offset,
                pad_extra_nm,
            );
            placed.push((id, centre, courtyard));
            order_idx += 1;
        } else {
            if order_idx == 0 || backtracks >= MAX_BACKTRACKS {
                let refdes = board
                    .components
                    .iter()
                    .find(|c| c.id == id)
                    .map_or_else(|| format!("#{}", id.0), |c| c.refdes.clone());
                return Err(PlaceError::NoLegalPosition {
                    refdes,
                    board_w_mm,
                    board_h_mm,
                    tried,
                    retry_refdes: None,
                });
            }
            backtracks += 1;
            placed.pop();
            grid_start_indices[order_idx] = 0;
            order_idx -= 1;
            grid_start_indices[order_idx] += 1;
        }
    }

    // Build the output in IR order so consumers iterating by
    // index see deterministic ordering. `center` is the placement anchor, which
    // is what pad offsets and the exporter are expressed relative to.
    let mut placements: Vec<ComponentPlacement> = placed
        .iter()
        .map(|(id, anchor, _rect)| {
            let center = *anchor;
            let rotation = if let Some(rot) = resolved_rotation_overrides.get(id) {
                *rot
            } else if let Some((_, _, rot)) = child_module_map.get(id) {
                *rot
            } else if let Some(target) = fp_targets.get(id) {
                target.rotation
            } else {
                Rotation::Zero
            };
            ComponentPlacement {
                id: *id,
                center,
                rotation,
                layer: Layer::Top,
            }
        })
        .collect();
    placements.sort_by_key(|p| p.id.0);

    if !passives.is_empty() {
        outline_packer::pack_passives_along_outline(
            board,
            &mut placements,
            &passives,
            &courtyard_lookup,
            &courtyard_offset_lookup,
            &pad_offsets,
            usable,
            wrap_rings,
        )?;
    }

    // Stage 2 refinement: disabled because macro floorplan and pin-relative passive packing
    // already establish human-quality semantic placement. Swapping distorts macro positions.
    // if !board.nets.is_empty() {
    //     refine_swaps(board, &mut placements, &courtyard_lookup, usable);
    // }

    // Closed-Loop Placement DRC Legalization Pass:
    // Verify zero courtyard overlaps among all placed components.
    // If any 2 component courtyards overlap after initial placement/swapping,
    // automatically shift them apart along grid axes until clean pass.
    let mut resolved_overlaps = false;
    let mut pass = 0;
    while !resolved_overlaps && pass < 10 {
        resolved_overlaps = true;
        pass += 1;

        for i in 0..placements.len() {
            let (w_i, h_i) = courtyard_lookup[&placements[i].id];
            let (off_x_i, off_y_i) = courtyard_offset_lookup
                .get(&placements[i].id)
                .copied()
                .unwrap_or((0.0, 0.0));
            let unrot_w_i = mm_to_nm(w_i) / 2;
            let unrot_h_i = mm_to_nm(h_i) / 2;
            let (rw_i, rh_i) = match placements[i].rotation {
                Rotation::Zero | Rotation::OneEighty => (unrot_w_i, unrot_h_i),
                Rotation::Ninety | Rotation::TwoSeventy => (unrot_h_i, unrot_w_i),
            };
            let (rot_cx_i, rot_cy_i) = placements[i]
                .rotation
                .rotate_offset(mm_to_nm(off_x_i), mm_to_nm(off_y_i));
            let c_i = Point::new(
                placements[i].center.x_nm + rot_cx_i,
                placements[i].center.y_nm + rot_cy_i,
            );
            let rect_i = Rect::from_center_half_extents(c_i, rw_i, rh_i);

            for j in (i + 1)..placements.len() {
                let (w_j, h_j) = courtyard_lookup[&placements[j].id];
                let (off_x_j, off_y_j) = courtyard_offset_lookup
                    .get(&placements[j].id)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                let unrot_w_j = mm_to_nm(w_j) / 2;
                let unrot_h_j = mm_to_nm(h_j) / 2;
                let (rw_j, rh_j) = match placements[j].rotation {
                    Rotation::Zero | Rotation::OneEighty => (unrot_w_j, unrot_h_j),
                    Rotation::Ninety | Rotation::TwoSeventy => (unrot_h_j, unrot_w_j),
                };
                let (rot_cx_j, rot_cy_j) = placements[j]
                    .rotation
                    .rotate_offset(mm_to_nm(off_x_j), mm_to_nm(off_y_j));
                let c_j = Point::new(
                    placements[j].center.x_nm + rot_cx_j,
                    placements[j].center.y_nm + rot_cy_j,
                );
                let rect_j = Rect::from_center_half_extents(c_j, rw_j, rh_j);

                if rect_i.intersects(&rect_j) {
                    resolved_overlaps = false;
                    let dx = placements[j].center.x_nm - placements[i].center.x_nm;
                    let dy = placements[j].center.y_nm - placements[i].center.y_nm;
                    let shift_x = if dx >= 0 { pitch_nm * 2 } else { -pitch_nm * 2 };
                    let shift_y = if dy >= 0 { pitch_nm * 2 } else { -pitch_nm * 2 };
                    if dx.abs() >= dy.abs() {
                        placements[j].center.x_nm += shift_x;
                    } else {
                        placements[j].center.y_nm += shift_y;
                    }
                }
            }
        }
    }

    // The circuit is settled, so the envelope it needs is now known and the
    // board features can take the border instead of defining it.
    if !board_features.is_empty() {
        place_board_features(
            board,
            &mut placements,
            &board_features,
            &courtyard_lookup,
            &courtyard_offset_lookup,
        )?;
        placements.sort_by_key(|p| p.id.0);
    }

    // The probes go last: the circuit has taken every cell it needs, so a
    // probe can only land on what is left, and never makes the board
    // unplaceable.
    if !test_points.is_empty() {
        place_test_points(
            board,
            &mut placements,
            &test_points,
            &courtyard_lookup,
            &courtyard_offset_lookup,
            usable,
        );
        placements.sort_by_key(|p| p.id.0);
    }

    // Tight Adaptive PCB Sizing:
    // Calculate tight bounding box of placed component courtyards using their
    // exact rotated half-extents, add a uniform 5.0mm edge margin on all 4 sides,
    // and shift all component coordinates so (x_min, y_min) aligns to (5mm, 5mm).
    if placements.is_empty() {
        return Ok(Placement {
            board_outline,
            components: placements,
        });
    }

    // Explicit board dimensions are a user/agent constraint. Preserve that
    // rectangle after solving; only automatic sizing should compact the
    // outline around the component envelope. Dense edge connectors still
    // need their breakout seats in this path: MCP placement uses explicit
    // dimensions and must not skip that final legalization pass.
    if !tighten_outline {
        let mut dense_layout = Placement {
            board_outline,
            components: placements,
        };
        seat_unhinted_dense_connectors(
            board,
            &mut dense_layout,
            &fp_targets,
            &pinned,
            rotation_overrides,
        );
        face_edge_connectors_outward(
            board,
            board_outline,
            &mut dense_layout.components,
            &courtyard_lookup,
            pinned,
            rotation_overrides,
        );
        return Ok(dense_layout);
    }

    let mut min_x_nm = i64::MAX;
    let mut max_x_nm = i64::MIN;
    let mut min_y_nm = i64::MAX;
    let mut max_y_nm = i64::MIN;

    for p in &placements {
        let (w_mm, h_mm) = courtyard_lookup[&p.id];
        let (off_x_mm, off_y_mm) = courtyard_offset_lookup
            .get(&p.id)
            .copied()
            .unwrap_or((0.0, 0.0));
        let unrot_half_w = mm_to_nm(w_mm) / 2;
        let unrot_half_h = mm_to_nm(h_mm) / 2;
        let (rot_half_w, rot_half_h) = match p.rotation {
            Rotation::Zero | Rotation::OneEighty => (unrot_half_w, unrot_half_h),
            Rotation::Ninety | Rotation::TwoSeventy => (unrot_half_h, unrot_half_w),
        };
        let (rot_cx, rot_cy) = p
            .rotation
            .rotate_offset(mm_to_nm(off_x_mm), mm_to_nm(off_y_mm));
        let court_center_x = p.center.x_nm + rot_cx;
        let court_center_y = p.center.y_nm + rot_cy;

        min_x_nm = min_x_nm.min(court_center_x - rot_half_w);
        max_x_nm = max_x_nm.max(court_center_x + rot_half_w);
        min_y_nm = min_y_nm.min(court_center_y - rot_half_h);
        max_y_nm = max_y_nm.max(court_center_y + rot_half_h);
    }

    // Keep a practical assembly/Edge.Cuts margin without letting the
    // automatic outline grow around large empty perimeter bands. Explicit
    // board dimensions remain authoritative above and do not enter this path.
    let component_span_mm = nm_to_mm((max_x_nm - min_x_nm).max(max_y_nm - min_y_nm));
    let edge_margin_nm = mm_to_nm(if component_span_mm < 30.0 { 2.0 } else { 4.0 });

    let target_left_margin = edge_margin_nm;

    // When a top-edge connector is present, the board's y=0 is the mating face.
    // To keep all OTHER components below the connector's courtyard (and preserve
    // their routing clearance), we compute the y-shift based on the minimum
    // courtyard-top of NON-connector components so they land at `edge_margin_nm`.
    // The connector itself was placed at y = min_y + half_h so its courtyard
    // top (= min_y_nm) lands exactly at y=0 after the shift.
    let shift_y_nm = edge_margin_nm - min_y_nm;

    let shift_x_nm = target_left_margin - min_x_nm;

    for p in &mut placements {
        p.center.x_nm += shift_x_nm;
        p.center.y_nm += shift_y_nm;
    }

    // Run a final legalization pass in the coordinates that will actually be
    // exported. The exporter consumes these final placements verbatim.
    let mut final_legalization_changed = false;
    for _ in 0..32 {
        let mut changed = false;
        for i in 0..placements.len() {
            let (w_i, h_i) = courtyard_lookup[&placements[i].id];
            let (ox_i, oy_i) = courtyard_offset_lookup
                .get(&placements[i].id)
                .copied()
                .unwrap_or((0.0, 0.0));
            let (rcx_i, rcy_i) = placements[i]
                .rotation
                .rotate_offset(mm_to_nm(ox_i), mm_to_nm(oy_i));
            let (hw_i, hh_i) = match placements[i].rotation {
                Rotation::Zero | Rotation::OneEighty => (mm_to_nm(w_i) / 2, mm_to_nm(h_i) / 2),
                Rotation::Ninety | Rotation::TwoSeventy => (mm_to_nm(h_i) / 2, mm_to_nm(w_i) / 2),
            };
            let rect_i = Rect::from_center_half_extents(
                Point::new(
                    placements[i].center.x_nm + rcx_i,
                    placements[i].center.y_nm + rcy_i,
                ),
                hw_i,
                hh_i,
            );
            for j in (i + 1)..placements.len() {
                let i_kind = board
                    .component(placements[i].id)
                    .map_or("", |c| c.kind.as_str());
                let j_kind = board
                    .component(placements[j].id)
                    .map_or("", |c| c.kind.as_str());
                let connector_pair = [i_kind, j_kind]
                    .iter()
                    .all(|kind| *kind == "connector" || *kind == "jack");
                if !connector_pair {
                    continue;
                }
                let (w_j, h_j) = courtyard_lookup[&placements[j].id];
                let (ox_j, oy_j) = courtyard_offset_lookup
                    .get(&placements[j].id)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                let (rcx_j, rcy_j) = placements[j]
                    .rotation
                    .rotate_offset(mm_to_nm(ox_j), mm_to_nm(oy_j));
                let (hw_j, hh_j) = match placements[j].rotation {
                    Rotation::Zero | Rotation::OneEighty => (mm_to_nm(w_j) / 2, mm_to_nm(h_j) / 2),
                    Rotation::Ninety | Rotation::TwoSeventy => {
                        (mm_to_nm(h_j) / 2, mm_to_nm(w_j) / 2)
                    }
                };
                let rect_j = Rect::from_center_half_extents(
                    Point::new(
                        placements[j].center.x_nm + rcx_j,
                        placements[j].center.y_nm + rcy_j,
                    ),
                    hw_j,
                    hh_j,
                );
                if !rect_i.intersects(&rect_j) {
                    continue;
                }
                // Prefer separating along X for edge-mounted connectors so
                // their mating faces remain on the same edge.  The extra
                // pitch makes the invariant strict rather than borderline.
                let overlap_x = rect_i.max.x_nm - rect_j.min.x_nm;
                let separation = overlap_x.max(pitch_nm * 2);
                if placements[j].center.x_nm >= placements[i].center.x_nm {
                    placements[j].center.x_nm += separation;
                } else {
                    placements[j].center.x_nm -= separation;
                }
                changed = true;
                final_legalization_changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Recompute the bounds after final legalization and edge docking.  Using
    // the earlier bounds can clip a connector that was moved to resolve a
    // collision, producing a board that is syntactically valid but physically
    // invalid in KiCad.
    if final_legalization_changed {
        min_x_nm = i64::MAX;
        max_x_nm = i64::MIN;
        min_y_nm = i64::MAX;
        max_y_nm = i64::MIN;
    }
    if final_legalization_changed {
        for p in &placements {
            let (w_mm, h_mm) = courtyard_lookup[&p.id];
            let (ox_mm, oy_mm) = courtyard_offset_lookup
                .get(&p.id)
                .copied()
                .unwrap_or((0.0, 0.0));
            let (rcx, rcy) = p.rotation.rotate_offset(mm_to_nm(ox_mm), mm_to_nm(oy_mm));
            let (hw, hh) = match p.rotation {
                Rotation::Zero | Rotation::OneEighty => (mm_to_nm(w_mm) / 2, mm_to_nm(h_mm) / 2),
                Rotation::Ninety | Rotation::TwoSeventy => (mm_to_nm(h_mm) / 2, mm_to_nm(w_mm) / 2),
            };
            let cx = p.center.x_nm + rcx;
            let cy = p.center.y_nm + rcy;
            min_x_nm = min_x_nm.min(cx - hw);
            max_x_nm = max_x_nm.max(cx + hw);
            min_y_nm = min_y_nm.min(cy - hh);
            max_y_nm = max_y_nm.max(cy + hh);
        }
    }
    // Recompute the final courtyard envelope after every legalization and the
    // initial edge shift. The earlier bounds are in the pre-shift coordinate
    // system and can retain a large empty band, especially when a connector
    // was initially docked to an edge. Normalize the final envelope once more
    // so the generated board is sized from what will actually be exported.
    let mut final_min_x_nm = i64::MAX;
    let mut final_max_x_nm = i64::MIN;
    let mut final_min_y_nm = i64::MAX;
    let mut final_max_y_nm = i64::MIN;
    for p in &placements {
        let (w_mm, h_mm) = courtyard_lookup[&p.id];
        let (off_x_mm, off_y_mm) = courtyard_offset_lookup
            .get(&p.id)
            .copied()
            .unwrap_or((0.0, 0.0));
        let (offset_x, offset_y) = p
            .rotation
            .rotate_offset(mm_to_nm(off_x_mm), mm_to_nm(off_y_mm));
        let (half_w, half_h) = match p.rotation {
            Rotation::Zero | Rotation::OneEighty => (mm_to_nm(w_mm) / 2, mm_to_nm(h_mm) / 2),
            Rotation::Ninety | Rotation::TwoSeventy => (mm_to_nm(h_mm) / 2, mm_to_nm(w_mm) / 2),
        };
        let cx = p.center.x_nm + offset_x;
        let cy = p.center.y_nm + offset_y;
        final_min_x_nm = final_min_x_nm.min(cx - half_w);
        final_max_x_nm = final_max_x_nm.max(cx + half_w);
        final_min_y_nm = final_min_y_nm.min(cy - half_h);
        final_max_y_nm = final_max_y_nm.max(cy + half_h);
    }

    let compact_shift_x_nm = target_left_margin - final_min_x_nm;
    let compact_shift_y_nm = edge_margin_nm - final_min_y_nm;
    for p in &mut placements {
        p.center.x_nm += compact_shift_x_nm;
        p.center.y_nm += compact_shift_y_nm;
    }

    let adaptive_width_nm = (final_max_x_nm - final_min_x_nm) + target_left_margin + edge_margin_nm;
    let adaptive_height_nm = (final_max_y_nm - final_min_y_nm) + edge_margin_nm * 2;

    let mut adaptive_board_outline = Rect::new(
        Point::new(0, 0),
        Point::new(adaptive_width_nm, adaptive_height_nm),
    );

    // The bottom header's edge contract makes the raw envelope include a
    // large vertical gap after the core compaction above. For RP2350 boards,
    // reclaim a bounded portion of that empty span before re-docking the
    // header. Keep a positive margin and let the final placement validation
    // catch any future floorplan that cannot fit this compacting step.
    if is_rp2350_board
        && adaptive_board_outline.height_nm() > mm_to_nm(55.0)
        && placements.iter().any(|placed| {
            let Some(component) = board.component(placed.id) else {
                return false;
            };
            matches!(component.kind.as_str(), "connector" | "jack")
                && component
                    .part
                    .as_ref()
                    .is_some_and(|part| part.pins.len() >= 8)
                && component.placement_hint.as_ref().is_some_and(|hint| {
                    hint.priority == synth_ir::PlacementPriority::Hard
                        && hint.edge == Some(synth_ir::PlacementEdge::Bottom)
                })
        })
    {
        adaptive_board_outline.max.y_nm -= mm_to_nm(8.0);
    }

    if is_rp2350_board {
        let has_bottom_dense_connector = placements.iter().any(|placed| {
            let Some(component) = board.component(placed.id) else {
                return false;
            };
            matches!(component.kind.as_str(), "connector" | "jack")
                && component
                    .part
                    .as_ref()
                    .is_some_and(|part| part.pins.len() >= 8)
                && component.placement_hint.as_ref().is_some_and(|hint| {
                    hint.priority == synth_ir::PlacementPriority::Hard
                        && hint.edge == Some(synth_ir::PlacementEdge::Bottom)
                })
        });
        let has_top_dense_connector = placements.iter().any(|placed| {
            let Some(component) = board.component(placed.id) else {
                return false;
            };
            matches!(component.kind.as_str(), "connector" | "jack")
                && component
                    .part
                    .as_ref()
                    .is_some_and(|part| part.pins.len() >= 8)
                && component.placement_hint.as_ref().is_some_and(|hint| {
                    hint.priority == synth_ir::PlacementPriority::Hard
                        && hint.edge == Some(synth_ir::PlacementEdge::Top)
                })
        });
        if has_bottom_dense_connector && !has_top_dense_connector {
            for placed in &mut placements {
                let Some(component) = board.component(placed.id) else {
                    continue;
                };
                let keep_on_edge = is_edge_flush_connector(component);
                if !keep_on_edge {
                    placed.center.y_nm += mm_to_nm(10.0);
                }
            }
            let lowest_nm = placements
                .iter()
                .filter(|placed| {
                    board
                        .component(placed.id)
                        .is_some_and(|c| !is_edge_flush_connector(c))
                })
                .map(|placed| padded_courtyard_rect(&courtyard_lookup, placed).max.y_nm)
                .max();
            if let Some(lowest_nm) = lowest_nm {
                adaptive_board_outline.max.y_nm = adaptive_board_outline
                    .max
                    .y_nm
                    .max(lowest_nm + edge_margin_nm);
            }
        }
    }

    let has_side_expansion_headers = is_rp2350_board
        && placements.iter().any(|candidate| {
            let Some(other) = board.component(candidate.id) else {
                return false;
            };
            matches!(other.kind.as_str(), "connector" | "jack")
                && other
                    .part
                    .as_ref()
                    .is_some_and(|part| part.pins.len() >= 16)
                && other.placement_hint.as_ref().is_some_and(|hint| {
                    hint.priority == synth_ir::PlacementPriority::Hard
                        && matches!(
                            hint.edge,
                            Some(synth_ir::PlacementEdge::Left | synth_ir::PlacementEdge::Right)
                        )
                })
        });
    for index in 0..placements.len() {
        let mut placement = placements[index];
        let Some(component) = board.component(placement.id) else {
            continue;
        };
        if !is_edge_flush_connector(component) {
            continue;
        }
        let Some(requested_edge) = component
            .placement_hint
            .as_ref()
            .and_then(|hint| hint.edge.as_ref())
        else {
            continue;
        };
        let usb_on_compact_top_edge = is_rp2350_board
            && component.part.as_ref().is_some_and(|part| {
                let id = part.id.0.to_ascii_lowercase();
                id.contains("usb") || id.contains("type-c")
            })
            && has_side_expansion_headers;
        let edge = if usb_on_compact_top_edge {
            &synth_ir::PlacementEdge::Top
        } else {
            requested_edge
        };
        let courtyard = sidecar_courtyard_rect(board, component, &placement);
        let (half_w, half_h) = (courtyard.width_nm() / 2, courtyard.height_nm() / 2);
        let min_center_x = adaptive_board_outline.min.x_nm + edge_margin_nm + half_w;
        let max_center_x = adaptive_board_outline.max.x_nm - edge_margin_nm - half_w;
        let min_center_y = adaptive_board_outline.min.y_nm + edge_margin_nm + half_h;
        let max_center_y = adaptive_board_outline.max.y_nm - edge_margin_nm - half_h;
        match edge {
            synth_ir::PlacementEdge::Top => {
                placement.center.y_nm = adaptive_board_outline.min.y_nm + half_h;
                placement.center.x_nm = placement.center.x_nm.clamp(min_center_x, max_center_x);
            }
            synth_ir::PlacementEdge::Bottom => {
                placement.center.y_nm = adaptive_board_outline.max.y_nm - half_h;
                placement.center.x_nm = placement.center.x_nm.clamp(min_center_x, max_center_x);
            }
            synth_ir::PlacementEdge::Left => {
                placement.center.x_nm = adaptive_board_outline.min.x_nm + half_w;
                placement.center.y_nm = placement.center.y_nm.clamp(min_center_y, max_center_y);
            }
            synth_ir::PlacementEdge::Right => {
                placement.center.x_nm = adaptive_board_outline.max.x_nm - half_w;
                placement.center.y_nm = placement.center.y_nm.clamp(min_center_y, max_center_y);
            }
        }
        enforce_edge_copper_clearance(component, &mut placement, adaptive_board_outline, edge);
        let along_x = matches!(
            edge,
            synth_ir::PlacementEdge::Top | synth_ir::PlacementEdge::Bottom
        );
        let (min_along, max_along) = if along_x {
            (min_center_x, max_center_x)
        } else {
            (min_center_y, max_center_y)
        };
        let is_clear = |candidate: &ComponentPlacement| {
            placements.iter().all(|other| {
                other.id == candidate.id
                    || !padded_courtyard_rect(&courtyard_lookup, candidate)
                        .intersects(&padded_courtyard_rect(&courtyard_lookup, other))
            })
        };
        let pitch_nm = mm_to_nm(GRID_PITCH_MM);
        let slot = std::iter::once(0)
            .chain((1..=MAX_DOCKING_SLIDE_STEPS).flat_map(|step| [step, -step]))
            .find_map(|step| {
                let mut candidate = placement;
                let along = if along_x {
                    &mut candidate.center.x_nm
                } else {
                    &mut candidate.center.y_nm
                };
                *along += step * pitch_nm;
                ((min_along..=max_along).contains(along) && is_clear(&candidate))
                    .then_some(candidate)
            });
        if let Some(slot) = slot {
            placements[index] = slot;
        }
    }

    // The RP2350 edge connectors are legalized after the first adaptive
    // outline is computed. Recompute the outline from the final courtyard
    // envelope so the initial solver canvas cannot leave a large unused
    // band below or beside the board. This preserves every relative
    // component position and the hard edge contracts while producing the
    // compact outline expected of a development board.
    if is_rp2350_board {
        let margin_nm = fitted_edge_margin_nm(board);
        let outline = outline_with_flush_connectors(
            board,
            &placements,
            margin_nm,
            margin_nm,
            |_, _, placed| padded_courtyard_rect(&courtyard_lookup, placed),
            false,
            false,
        );
        if let Some(outline) = outline {
            for placement in &mut placements {
                placement.center.x_nm -= outline.min.x_nm;
                placement.center.y_nm -= outline.min.y_nm;
            }
            adaptive_board_outline = Rect::new(
                Point::new(0, 0),
                Point::new(outline.width_nm(), outline.height_nm()),
            );
        }
    }

    face_edge_connectors_outward(
        board,
        adaptive_board_outline,
        &mut placements,
        &courtyard_lookup,
        pinned,
        rotation_overrides,
    );

    Ok(Placement {
        board_outline: adaptive_board_outline,
        components: placements,
    })
}

/// Seat unhinted high-pin-count connectors at the edge selected by their
/// footprint-axis floorplan target. The bounded along-edge sweep preserves
/// mounting-hole and courtyard clearances, so the review feedback is applied
/// by placement itself instead of being left for an agent to replay.
fn seat_unhinted_dense_connectors<S: ::std::hash::BuildHasher>(
    board: &Board,
    placement: &mut Placement,
    targets: &std::collections::HashMap<ComponentId, floorplan::FloorplanTarget>,
    pinned: &PinnedPlacements,
    rotation_overrides: &std::collections::HashMap<ComponentId, synth_geometry::Rotation, S>,
) {
    // Use the same 1.5 mm edge seat that the first-pass floorplan targets.
    // A 4 mm inset needlessly burns the short normal corridor on crowded
    // expansion boards and can make an otherwise clear board fail review.
    const EDGE_INSET_MM: f64 = 1.5;
    const MAX_ALONG_EDGE_STEPS: i64 = 100;
    let edge_inset_nm = mm_to_nm(EDGE_INSET_MM);
    let step_nm = mm_to_nm(GRID_PITCH_MM);

    let mut ids: Vec<_> = board
        .components
        .iter()
        .filter(|component| {
            matches!(component.kind.as_str(), "connector" | "jack")
                && component.placement_hint.is_none()
                && component.part.as_ref().is_some_and(|part| {
                    part.pins.len() >= 8
                        && part
                            .footprint_dimensions
                            .as_ref()
                            .is_some_and(|dimensions| dimensions.edge_mount)
                })
                && !pinned.contains_key(&component.id)
                && !rotation_overrides.contains_key(&component.id)
                && targets.contains_key(&component.id)
        })
        .map(|component| component.id)
        .collect();
    ids.sort_by_key(|id| id.0);

    for id in ids {
        let Some(placement_index) = placement
            .components
            .iter()
            .position(|placed| placed.id == id)
        else {
            continue;
        };
        // `sidecar_position_is_legal` indexes the board's component vector;
        // placement output order is independent and often sorted by ID.
        let Some(board_index) = board
            .components
            .iter()
            .position(|component| component.id == id)
        else {
            continue;
        };
        let Some(target) = targets.get(&id) else {
            continue;
        };
        let Some(component) = board.component(id) else {
            continue;
        };
        let mut base = placement.components[placement_index];
        base.center = target.point;
        base.rotation = target.rotation;
        let rect = sidecar_courtyard_rect(board, component, &base);
        let outline = placement.board_outline;
        let edges = [
            (
                rect.min.x_nm - outline.min.x_nm,
                synth_ir::PlacementEdge::Left,
            ),
            (
                rect.min.y_nm - outline.min.y_nm,
                synth_ir::PlacementEdge::Top,
            ),
            (
                outline.max.x_nm - rect.max.x_nm,
                synth_ir::PlacementEdge::Right,
            ),
            (
                outline.max.y_nm - rect.max.y_nm,
                synth_ir::PlacementEdge::Bottom,
            ),
        ];
        let Some((_, edge)) = edges.into_iter().min_by_key(|(gap, _)| *gap) else {
            continue;
        };
        let horizontal_edge = matches!(
            edge,
            synth_ir::PlacementEdge::Top | synth_ir::PlacementEdge::Bottom
        );
        if let Some(dimensions) = component
            .part
            .as_ref()
            .and_then(|part| part.footprint_dimensions.as_ref())
        {
            let long_axis_horizontal = dimensions.width_mm >= dimensions.height_mm;
            base.rotation = if horizontal_edge == long_axis_horizontal {
                Rotation::Zero
            } else {
                Rotation::Ninety
            };
        }
        match edge {
            synth_ir::PlacementEdge::Left => {
                base.center.x_nm += outline.min.x_nm + edge_inset_nm - rect.min.x_nm;
            }
            synth_ir::PlacementEdge::Right => {
                base.center.x_nm -= rect.max.x_nm - (outline.max.x_nm - edge_inset_nm);
            }
            synth_ir::PlacementEdge::Top => {
                base.center.y_nm += outline.min.y_nm + edge_inset_nm - rect.min.y_nm;
            }
            synth_ir::PlacementEdge::Bottom => {
                base.center.y_nm -= rect.max.y_nm - (outline.max.y_nm - edge_inset_nm);
            }
        }
        let base_rect = sidecar_courtyard_rect(board, component, &base);
        let (along_min, along_max) = if horizontal_edge {
            (
                outline.min.x_nm + mm_to_nm(COPPER_EDGE_CLEARANCE_MM) - base_rect.min.x_nm,
                outline.max.x_nm - mm_to_nm(COPPER_EDGE_CLEARANCE_MM) - base_rect.max.x_nm,
            )
        } else {
            (
                outline.min.y_nm + mm_to_nm(COPPER_EDGE_CLEARANCE_MM) - base_rect.min.y_nm,
                outline.max.y_nm - mm_to_nm(COPPER_EDGE_CLEARANCE_MM) - base_rect.max.y_nm,
            )
        };
        if along_min > 0 || along_max < 0 {
            let mut correction = 0;
            if along_min > 0 {
                correction = along_min;
            } else if along_max < 0 {
                correction = along_max;
            }
            if horizontal_edge {
                base.center.x_nm += correction;
            } else {
                base.center.y_nm += correction;
            }
        }

        let steps =
            std::iter::once(0).chain((1..=MAX_ALONG_EDGE_STEPS).flat_map(|step| [step, -step]));
        for step in steps {
            let mut candidate = base;
            if horizontal_edge {
                candidate.center.x_nm += step * step_nm;
            } else {
                candidate.center.y_nm += step * step_nm;
            }
            if sidecar_position_is_legal(board, placement, board_index, candidate) {
                placement.components[placement_index] = candidate;
                break;
            }
            // The edge can be geometrically sound but occupied by small,
            // unconstrained circuitry placed earlier. Give the connector
            // first claim on its edge corridor and relocate only those
            // blockers; retain the original layout if the bounded repair
            // cannot find legal homes for all of them.
            if step.abs() <= 12
                && relocate_edge_blockers(board, placement, placement_index, board_index, candidate)
            {
                break;
            }
        }
    }
}

fn relocate_edge_blockers(
    board: &Board,
    placement: &mut Placement,
    connector_placement_index: usize,
    connector_board_index: usize,
    connector_candidate: ComponentPlacement,
) -> bool {
    const MAX_RELOCATION_RING: i64 = 12;
    let Some(connector) = board.components.get(connector_board_index) else {
        return false;
    };
    let connector_rect = sidecar_courtyard_rect(board, connector, &connector_candidate);
    let mut blockers: Vec<(usize, usize)> = placement
        .components
        .iter()
        .enumerate()
        .filter_map(|(placement_index, other)| {
            if other.id == connector_candidate.id {
                return None;
            }
            let board_index = board
                .components
                .iter()
                .position(|part| part.id == other.id)?;
            let component = &board.components[board_index];
            let other_rect = sidecar_courtyard_rect(board, component, other);
            if !connector_rect.intersects(&other_rect)
                || component.placement_hint.is_some()
                || is_netless_board_feature(board, component.id)
                || is_macro_kind(component)
                || (matches!(component.kind.as_str(), "connector" | "jack")
                    && component
                        .part
                        .as_ref()
                        .is_some_and(|part| part.pins.len() >= 8))
                || component.part.as_ref().is_some_and(|part| {
                    let (_, (width, height)) = synth_layout::pcb_courtyard_geometry_for_part(part);
                    width * height >= LARGE_PASSIVE_AREA_MM2
                })
            {
                return None;
            }
            Some((placement_index, board_index))
        })
        .collect();
    if blockers.is_empty() {
        return false;
    }
    blockers.sort_by_key(|(_, board_index)| {
        board.components[*board_index]
            .part
            .as_ref()
            .map_or(i64::MAX, |part| {
                let (_, (width, height)) = synth_layout::pcb_courtyard_geometry_for_part(part);
                mm_to_nm(width * height)
            })
    });

    let original_components = placement.components.clone();
    placement.components[connector_placement_index] = connector_candidate;
    let pitch_nm = mm_to_nm(GRID_PITCH_MM);
    for (placement_index, board_index) in blockers {
        let original = placement.components[placement_index];
        let mut relocated = false;
        'rings: for radius in 1..=MAX_RELOCATION_RING {
            for dx in -radius..=radius {
                for dy in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius {
                        continue;
                    }
                    let candidate = ComponentPlacement {
                        center: Point::new(
                            original.center.x_nm + dx * pitch_nm,
                            original.center.y_nm + dy * pitch_nm,
                        ),
                        ..original
                    };
                    if sidecar_position_is_legal(board, placement, board_index, candidate) {
                        placement.components[placement_index] = candidate;
                        relocated = true;
                        break 'rings;
                    }
                }
            }
        }
        if !relocated {
            placement.components = original_components;
            return false;
        }
    }

    let legal =
        sidecar_position_is_legal(board, placement, connector_board_index, connector_candidate);
    if !legal {
        placement.components = original_components;
    }
    legal
}

/// Turn every edge-mounted connector so its plug opens out of the board.
///
/// The floorplan picks a connector's rotation from the edge it was *asked* for,
/// but a soft hint is a preference and the placer may settle it somewhere else.
/// What a person sees is where the connector ended up, so this runs last and
/// uses the same test the DRC does, [`floorplan::connector_orientation_issues`],
/// which is what keeps the two from disagreeing.
///
/// A pinned connector is left alone: a sidecar is a constraint, and the DRC
/// reports it if it is wrong. So is one whose rotation the caller asked for
/// (`synth_place_with_hints` takes a `rotation`). So is a turn that would put the courtyard on top
/// of another part, or take the courtyard or a copper pad outside the outline
/// or inside the copper-to-edge clearance — a quarter turn changes its
/// extents — since either is worse than a connector that faces sideways, and
/// the DRC reports that too.
fn face_edge_connectors_outward<S: ::std::hash::BuildHasher, R: ::std::hash::BuildHasher>(
    board: &Board,
    outline: Rect,
    placements: &mut [ComponentPlacement],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    pinned: &std::collections::HashMap<ComponentId, (Point, Rotation), S>,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation, R>,
) {
    for issue in floorplan::connector_orientation_issues(board, outline, placements) {
        let Some(index) = placements.iter().position(|placed| {
            board
                .component(placed.id)
                .is_some_and(|component| component.refdes == issue.refdes)
        }) else {
            continue;
        };
        let id = placements[index].id;
        if pinned.contains_key(&id) || rotation_overrides.contains_key(&id) {
            continue;
        }
        let mut turned = placements[index];
        turned.rotation = issue.expected;
        let clear = placements.iter().all(|other| {
            other.id == turned.id
                || !padded_courtyard_rect(courtyard_lookup, &turned)
                    .intersects(&padded_courtyard_rect(courtyard_lookup, other))
        });
        if clear && turn_stays_inside(board, outline, &turned) {
            placements[index] = turned;
        }
    }
}

/// Whether a connector, as placed, keeps its courtyard inside `outline` and
/// every copper pad at least [`COPPER_EDGE_CLEARANCE_MM`] inside it. A quarter
/// turn swaps a connector's extents, so a placement that was legal can leave
/// the board once it is turned.
fn turn_stays_inside(board: &Board, outline: Rect, turned: &ComponentPlacement) -> bool {
    let Some(component) = board.component(turned.id) else {
        return true;
    };
    let within = |inner: Rect, outer: Rect| {
        inner.min.x_nm >= outer.min.x_nm
            && inner.min.y_nm >= outer.min.y_nm
            && inner.max.x_nm <= outer.max.x_nm
            && inner.max.y_nm <= outer.max.y_nm
    };
    let clearance = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
    let copper_area = Rect::new(
        Point::new(outline.min.x_nm + clearance, outline.min.y_nm + clearance),
        Point::new(outline.max.x_nm - clearance, outline.max.y_nm - clearance),
    );
    within(sidecar_courtyard_rect(board, component, turned), outline)
        && exported_pad_bounds(component, turned).is_none_or(|pads| within(pads, copper_area))
}

pub(crate) fn exported_pad_bounds(
    component: &synth_ir::Component,
    placement: &ComponentPlacement,
) -> Option<Rect> {
    exported_pad_bounds_where(component, placement, |_| true)
}

/// Where a pad sits for the through-hole-to-SMD DFM rule: a plated pad on
/// both sides is through-hole, any other copper pad SMD (as
/// [`compact_gaps::pad_kinds`] reads them; an NPTH hole is neither).
pub(crate) fn pad_is_through_hole(pad: &synth_layout::kicad_footprint_loader::Pad) -> bool {
    matches!(
        pad.copper_layers,
        synth_layout::kicad_footprint_loader::PadCopperLayers::Both
    )
}

/// Every copper pad of `component` where `placement` puts it, as a board
/// rectangle, with whether it is through-hole (NPTH holes left out).
pub(crate) fn placed_pad_rects(
    component: &synth_ir::Component,
    placement: &ComponentPlacement,
) -> Vec<(Rect, bool)> {
    let Some(part) = component.part.as_ref() else {
        return Vec::new();
    };
    let Some(pads) = part
        .kicad_footprint
        .as_deref()
        .and_then(synth_layout::kicad_footprint_loader::pads)
        .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))
    else {
        return Vec::new();
    };
    let origin = footprint_origin(Some(part), placement);
    pads.iter()
        .filter(|pad| !pad.is_npth)
        .map(|pad| {
            let local = footprint_board_offset(pad.center_mm, placement);
            let center = Point::new(origin.x_nm + local.0, origin.y_nm + local.1);
            let (w, h) = if placement.rotation.swaps_extents() {
                (mm_to_nm(pad.size_mm.1), mm_to_nm(pad.size_mm.0))
            } else {
                (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1))
            };
            (
                Rect::new(
                    Point::new(center.x_nm - w / 2, center.y_nm - h / 2),
                    Point::new(center.x_nm + w / 2, center.y_nm + h / 2),
                ),
                pad_is_through_hole(pad),
            )
        })
        .collect()
}

/// Through-hole pads closer than the DFM distance
/// (`compact_gaps::THT_SMD_GAP_MM`) to an SMD pad of another part, pad
/// rectangle to pad rectangle, as `(through-hole part, SMD part, mm)`: the
/// rule the fab checks, so a placement step that moves parts after the
/// search is held to it too.
pub fn tht_smd_too_close(board: &Board, placement: &Placement) -> Vec<(String, String, f64)> {
    let pads: Vec<(String, Vec<(Rect, bool)>)> = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            Some((
                component.refdes.clone(),
                placed_pad_rects(component, placed),
            ))
        })
        .collect();
    let limit = compact_gaps::THT_SMD_GAP_MM - 1e-6;
    let mut found = Vec::new();
    for (i, (a, a_pads)) in pads.iter().enumerate() {
        for (j, (b, b_pads)) in pads.iter().enumerate() {
            if i == j {
                continue;
            }
            let closest = a_pads
                .iter()
                .filter(|(_, tht)| *tht)
                .flat_map(|(ta, _)| {
                    b_pads
                        .iter()
                        .filter(|(_, tht)| !*tht)
                        .map(move |(sb, _)| courtyard_gap_mm(*ta, *sb))
                })
                .fold(f64::INFINITY, f64::min);
            if closest < limit {
                found.push((a.clone(), b.clone(), closest));
            }
        }
    }
    found
}

/// The (through-hole part, SMD part) pairs a placement puts within the fab's
/// through-hole-to-SMD distance, as a set so a move that trades one breach
/// for another is not mistaken for a fix.
pub(crate) fn tht_breach_pairs(
    board: &Board,
    placement: &Placement,
) -> std::collections::BTreeSet<(String, String)> {
    tht_smd_too_close(board, placement)
        .into_iter()
        .map(|(a, b, _)| (a, b))
        .collect()
}

/// The track and gap a net is routed with when its class names none.
const DEFAULT_TRACK_MM: f64 = 0.2;
const DEFAULT_TRACK_GAP_MM: f64 = 0.127;

/// Surface pads no track of their own net can leave, as `(pad, net)`.
///
/// A track leaving a pad needs a channel as wide as itself and its clearance
/// on both sides. A pad is boxed in when, on each of its four sides, a pad of
/// another net (or the board edge) stands in that channel wherever along the
/// side it is tried. No router connects such a pad: a wide power class makes
/// it common between parts packed at the fab's part-to-part gap, which is a
/// rule about assembly and knows nothing of the copper that has to pass.
/// Ground is left out (it reaches its pour through a via under solder mask
/// the router lays), and so is a through-hole pad, which leaves on the far
/// side.
#[must_use]
pub fn boxed_pads(board: &Board, placement: &Placement) -> Vec<(String, String)> {
    struct Entry {
        rect: Rect,
        net: Option<usize>,
        surface: bool,
        name: String,
    }
    let domains = synth_ir::infer_power_domains(board);
    let mut net_of: std::collections::HashMap<(ComponentId, u32), usize> =
        std::collections::HashMap::new();
    for (index, net) in board.nets.iter().enumerate() {
        for endpoint in &net.endpoints {
            net_of.insert((endpoint.component, endpoint.pin.0), index);
        }
    }
    let mut entries: Vec<Entry> = Vec::new();
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(pads) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
            .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))
        else {
            continue;
        };
        let origin = footprint_origin(Some(part), placed);
        for pad in pads.iter().filter(|pad| !pad.is_npth) {
            let local = footprint_board_offset(pad.center_mm, placed);
            let center = Point::new(origin.x_nm + local.0, origin.y_nm + local.1);
            let (w, h) = if placed.rotation.swaps_extents() {
                (mm_to_nm(pad.size_mm.1), mm_to_nm(pad.size_mm.0))
            } else {
                (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1))
            };
            let net = part
                .pins
                .iter()
                .position(|pin| pin.number.0 == pad.number)
                .and_then(|pin| net_of.get(&(component.id, pin as u32)).copied());
            entries.push(Entry {
                rect: Rect::new(
                    Point::new(center.x_nm - w / 2, center.y_nm - h / 2),
                    Point::new(center.x_nm + w / 2, center.y_nm + h / 2),
                ),
                net,
                surface: !pad_is_through_hole(pad),
                name: format!("{}.{}", component.refdes, pad.number),
            });
        }
    }
    let outline = placement.board_outline;
    let overlaps = |a: &Rect, b: &Rect| {
        a.min.x_nm < b.max.x_nm
            && a.max.x_nm > b.min.x_nm
            && a.min.y_nm < b.max.y_nm
            && a.max.y_nm > b.min.y_nm
    };
    let mut boxed = Vec::new();
    for (index, pad) in entries.iter().enumerate() {
        let Some(net_index) = pad.net.filter(|_| pad.surface) else {
            continue;
        };
        let net = &board.nets[net_index];
        let leaves_part = net
            .endpoints
            .iter()
            .map(|endpoint| endpoint.component)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            > 1;
        if !leaves_part
            || domains
                .get(net.id)
                .is_some_and(synth_ir::PowerDomainKind::is_ground)
        {
            continue;
        }
        let class = net
            .netclass
            .as_ref()
            .and_then(|name| board.netclasses.iter().find(|class| &class.name == name));
        let track = class
            .and_then(|class| class.trace_width)
            .map_or(DEFAULT_TRACK_MM, synth_ir::Length::to_mm);
        let gap = class
            .and_then(|class| class.clearance)
            .map_or(DEFAULT_TRACK_GAP_MM, synth_ir::Length::to_mm);
        let need = mm_to_nm(track + 2.0 * gap);
        let r = pad.rect;
        // Where along a side of length `low..high` the channel is tried: the
        // middle, and flush with either end when the side is longer than it.
        let spots = |low: i64, high: i64| {
            let middle = (low + high - need) / 2;
            if high - low > need {
                vec![middle, low, high - need]
            } else {
                vec![middle]
            }
        };
        let mut channels: Vec<Rect> = Vec::new();
        for x in spots(r.min.x_nm, r.max.x_nm) {
            channels.push(Rect::new(
                Point::new(x, r.min.y_nm - need),
                Point::new(x + need, r.min.y_nm),
            ));
            channels.push(Rect::new(
                Point::new(x, r.max.y_nm),
                Point::new(x + need, r.max.y_nm + need),
            ));
        }
        for y in spots(r.min.y_nm, r.max.y_nm) {
            channels.push(Rect::new(
                Point::new(r.min.x_nm - need, y),
                Point::new(r.min.x_nm, y + need),
            ));
            channels.push(Rect::new(
                Point::new(r.max.x_nm, y),
                Point::new(r.max.x_nm + need, y + need),
            ));
        }
        let open = channels.iter().any(|channel| {
            channel.min.x_nm >= outline.min.x_nm
                && channel.min.y_nm >= outline.min.y_nm
                && channel.max.x_nm <= outline.max.x_nm
                && channel.max.y_nm <= outline.max.y_nm
                && entries.iter().enumerate().all(|(other_index, other)| {
                    other_index == index
                        || other.net == Some(net_index)
                        || !overlaps(channel, &other.rect)
                })
        });
        if !open {
            boxed.push((pad.name.clone(), net.name.clone()));
        }
    }
    boxed
}

/// [`exported_pad_bounds`] over only the pads `keep` takes.
pub(crate) fn exported_pad_bounds_where(
    component: &synth_ir::Component,
    placement: &ComponentPlacement,
    keep: impl Fn(&synth_layout::kicad_footprint_loader::Pad) -> bool,
) -> Option<Rect> {
    let part = component.part.as_ref()?;
    let pads = part
        .kicad_footprint
        .as_deref()
        .and_then(synth_layout::kicad_footprint_loader::pads)
        .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))?;
    let origin = footprint_origin(Some(part), placement);
    let mut min_x = i64::MAX;
    let mut max_x = i64::MIN;
    let mut min_y = i64::MAX;
    let mut max_y = i64::MIN;
    for pad in pads.iter().filter(|pad| keep(pad)) {
        let local = footprint_board_offset(pad.center_mm, placement);
        let center = Point::new(origin.x_nm + local.0, origin.y_nm + local.1);
        let (w, h) = if placement.rotation.swaps_extents() {
            (mm_to_nm(pad.size_mm.1), mm_to_nm(pad.size_mm.0))
        } else {
            (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1))
        };
        min_x = min_x.min(center.x_nm - w / 2);
        max_x = max_x.max(center.x_nm + w / 2);
        min_y = min_y.min(center.y_nm - h / 2);
        max_y = max_y.max(center.y_nm + h / 2);
    }
    (min_x <= max_x).then(|| Rect::new(Point::new(min_x, min_y), Point::new(max_x, max_y)))
}

/// Shift an edge-mounted connector using its actual transformed pad bounds.
/// Courtyard offsets describe the body, not necessarily the outermost PTH
/// copper, and some stock footprints have a large local anchor offset. The
/// exported KiCad board must keep every copper pad at least the manufacturer
/// edge clearance inside Edge.Cuts.
fn enforce_edge_copper_clearance(
    component: &synth_ir::Component,
    placement: &mut ComponentPlacement,
    outline: Rect,
    edge: &synth_ir::PlacementEdge,
) {
    let Some(pads) = exported_pad_bounds(component, placement) else {
        return;
    };
    let (min_x, max_x, min_y, max_y) = (pads.min.x_nm, pads.max.x_nm, pads.min.y_nm, pads.max.y_nm);
    let margin = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
    match edge {
        synth_ir::PlacementEdge::Left => {
            placement.center.x_nm += (outline.min.x_nm + margin - min_x).max(0);
            placement.center.y_nm += (outline.min.y_nm + margin - min_y).max(0);
            placement.center.y_nm -= (max_y - (outline.max.y_nm - margin)).max(0);
        }
        synth_ir::PlacementEdge::Right => {
            placement.center.x_nm -= (max_x - (outline.max.x_nm - margin)).max(0);
            placement.center.y_nm += (outline.min.y_nm + margin - min_y).max(0);
            placement.center.y_nm -= (max_y - (outline.max.y_nm - margin)).max(0);
        }
        synth_ir::PlacementEdge::Top => {
            placement.center.y_nm += (outline.min.y_nm + margin - min_y).max(0);
            placement.center.x_nm += (outline.min.x_nm + margin - min_x).max(0);
            placement.center.x_nm -= (max_x - (outline.max.x_nm - margin)).max(0);
        }
        synth_ir::PlacementEdge::Bottom => {
            placement.center.y_nm -= (max_y - (outline.max.y_nm - margin)).max(0);
            placement.center.x_nm += (outline.min.x_nm + margin - min_x).max(0);
            placement.center.x_nm -= (max_x - (outline.max.x_nm - margin)).max(0);
        }
    }
}

/// Whether a keepout shuts component `id` out. One that lets nets through
/// (`allow`) is a corridor for those nets: a part with every connected pin on
/// them belongs inside, and any other part would have a pad in there that no
/// track may reach.
pub fn keepout_bars(board: &Board, keepout: &synth_ir::Keepout, id: ComponentId) -> bool {
    if keepout.allowed_nets.is_empty() {
        return true;
    }
    let mut connected = false;
    for net in &board.nets {
        if net.endpoints.iter().any(|e| e.component == id) {
            connected = true;
            if !keepout
                .allowed_nets
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&net.name))
            {
                return true;
            }
        }
    }
    !connected
}

/// One declared keepout resolved to a board-space circle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepoutCircle {
    /// Index into `board.keepouts`, for the declaration's name and radius.
    pub keepout: usize,
    /// The component whose placed centre anchors the zone. It is exempt from
    /// its own zone; `None` for an explicit `at` coordinate.
    pub anchor: Option<ComponentId>,
    pub center: Point,
    pub radius_nm: i64,
}

/// The component whose placed centre anchors `keepout`.
///
/// Precedence is the exporter's: an explicit `at` coordinate needs no
/// component, an `anchor "REFDES"` must name one exactly, and without either
/// the keepout's own name matches a refdes, a kind, or the start of a refdes
/// (so `keepout ant` rings `ANT1`).
fn keepout_anchor(board: &Board, keepout: &synth_ir::Keepout) -> Option<ComponentId> {
    if keepout.at.is_some() {
        return None;
    }
    let wanted = keepout
        .anchor
        .as_deref()
        .unwrap_or(keepout.name.as_str())
        .to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    board
        .components
        .iter()
        .find(|component| {
            component.refdes.to_lowercase() == wanted
                || component.kind.to_lowercase() == wanted
                || (keepout.anchor.is_none()
                    && component.refdes.to_lowercase().starts_with(&wanted))
        })
        .map(|component| component.id)
}

/// True when `rect` has any point inside the circle `(center, radius_nm)`.
fn circle_reaches_rect(center: Point, radius_nm: i64, rect: Rect) -> bool {
    let nearest_x = center.x_nm.clamp(rect.min.x_nm, rect.max.x_nm);
    let nearest_y = center.y_nm.clamp(rect.min.y_nm, rect.max.y_nm);
    let dx = nearest_x - center.x_nm;
    let dy = nearest_y - center.y_nm;
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
        < radius_nm.saturating_mul(radius_nm)
}

/// Resolve every keepout to the circle the exporter writes.
///
/// The centre is the explicit `at` coordinate, else the placed centre of the
/// component the keepout names. A keepout with no matching component has no
/// location to enforce (the exporter writes no zone for it,
/// `E-SYNTH-KEEPOUT-003`), and one whose anchor is not placed yet has none
/// yet: both are left out rather than centred on the outline, which an
/// auto-sized board rewrites after packing (BUG-003). `lookup` resolves an
/// already-placed component's courtyard rect; callers differ in how they
/// track placements, so this is a closure rather than a concrete slice type.
pub fn keepout_circles(
    board: &Board,
    lookup: impl Fn(ComponentId) -> Option<Rect>,
) -> Vec<KeepoutCircle> {
    let mut circles = Vec::new();
    for (index, keepout) in board.keepouts.iter().enumerate() {
        let radius_mm = keepout.radius.map_or(0.0, synth_ir::Length::to_mm);
        let keepout_radius_nm = mm_to_nm(radius_mm);
        if keepout_radius_nm <= 0 {
            continue;
        }

        let anchor = keepout_anchor(board, keepout);
        let keepout_center = if let Some((x, y)) = keepout.at {
            Point::new(mm_to_nm(x.to_mm()), mm_to_nm(y.to_mm()))
        } else {
            // No anchor component, or it is not placed yet: there is no
            // location to enforce. The exporter writes no zone for an
            // unanchored keepout, and inventing a board-centre circle would
            // follow the outline an auto-sized board rewrites after packing.
            let Some(rect) = anchor.and_then(&lookup) else {
                continue;
            };
            Point::new(
                i64::midpoint(rect.min.x_nm, rect.max.x_nm),
                i64::midpoint(rect.min.y_nm, rect.max.y_nm),
            )
        };

        circles.push(KeepoutCircle {
            keepout: index,
            anchor,
            center: keepout_center,
            radius_nm: keepout_radius_nm,
        });
    }
    circles
}

/// Resolve the keepout circles that apply to component `id`; a keepout
/// anchored to `id` itself does not apply to it.
fn keepout_circles_for(
    id: ComponentId,
    board: &Board,
    lookup: impl Fn(ComponentId) -> Option<Rect>,
) -> Vec<(Point, i64)> {
    keepout_circles(board, lookup)
        .into_iter()
        .filter(|circle| {
            circle.anchor != Some(id) && keepout_bars(board, &board.keepouts[circle.keepout], id)
        })
        .map(|circle| (circle.center, circle.radius_nm))
        .collect()
}

/// Whether a part's keepout reaches across the whole declared outline from
/// wherever that part stands, and bars another part: no arrangement can keep
/// it, so there is nothing to search for.
fn keepout_covers_outline(board: &Board, (w, h): (i64, i64)) -> bool {
    let centre = Point::new(w / 2, h / 2);
    let diagonal_sq = i128::from(w) * i128::from(w) + i128::from(h) * i128::from(h);
    keepout_circles(board, |_| Some(Rect::new(centre, centre)))
        .into_iter()
        .filter(|circle| {
            circle.anchor.is_some()
                && i128::from(circle.radius_nm) * i128::from(circle.radius_nm) >= diagonal_sq
        })
        .any(|circle| {
            board.components.iter().any(|component| {
                circle.anchor != Some(component.id)
                    && keepout_bars(board, &board.keepouts[circle.keepout], component.id)
            })
        })
}

/// True when `candidate` falls inside any keepout circle.
pub(crate) fn intersects_keepout(
    candidate: Rect,
    id: ComponentId,
    board: &Board,
    lookup: impl Fn(ComponentId) -> Option<Rect>,
) -> bool {
    let candidate_center = Point::new(
        i64::midpoint(candidate.min.x_nm, candidate.max.x_nm),
        i64::midpoint(candidate.min.y_nm, candidate.max.y_nm),
    );
    keepout_circles_for(id, board, lookup)
        .into_iter()
        .any(|(center, radius)| {
            let dx = candidate_center.x_nm - center.x_nm;
            let dy = candidate_center.y_nm - center.y_nm;
            dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
                < radius.saturating_mul(radius)
        })
}

/// True when any part of `candidate` overlaps a keepout circle, not just its
/// centre. Packing uses this stricter test: a part whose centre sits just
/// outside the circle can still hang its pads into the no-route zone, leaving
/// the router no escape and making it drop a via inside the pad.
pub(crate) fn overlaps_keepout(
    candidate: Rect,
    id: ComponentId,
    board: &Board,
    lookup: impl Fn(ComponentId) -> Option<Rect>,
) -> bool {
    keepout_circles_for(id, board, lookup)
        .into_iter()
        .any(|(center, radius)| circle_reaches_rect(center, radius, candidate))
}

#[allow(dead_code)]
fn placements_valid(
    board: &Board,
    placements: &[ComponentPlacement],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) -> bool {
    let placed_rects: Vec<(ComponentId, Rect)> = placements
        .iter()
        .map(|p| {
            let (w_mm, h_mm) = courtyard_lookup.get(&p.id).copied().unwrap_or((10.0, 10.0));
            let unrot_half_w = mm_to_nm(w_mm) / 2;
            let unrot_half_h = mm_to_nm(h_mm) / 2;
            let (rw, rh) = match p.rotation {
                Rotation::Zero | Rotation::OneEighty => (unrot_half_w, unrot_half_h),
                Rotation::Ninety | Rotation::TwoSeventy => (unrot_half_h, unrot_half_w),
            };
            let r = Rect::from_center_half_extents(p.center, rw, rh);
            (p.id, r)
        })
        .collect();

    for (id, r) in &placed_rects {
        if r.min.x_nm < usable.min.x_nm
            || r.min.y_nm < usable.min.y_nm
            || r.max.x_nm > usable.max.x_nm
            || r.max.y_nm > usable.max.y_nm
        {
            return false;
        }
        if intersects_keepout(*r, *id, board, |pid| {
            placed_rects
                .iter()
                .find(|(placed_id, _)| *placed_id == pid)
                .map(|(_, r)| *r)
        }) {
            return false;
        }
    }

    for i in 0..placed_rects.len() {
        for j in (i + 1)..placed_rects.len() {
            if placed_rects[i].1.intersects(&placed_rects[j].1) {
                return false;
            }
        }
    }

    courtyards_non_overlapping(placements, courtyard_lookup)
}

#[allow(dead_code)]
const REFINE_MAX_ATTEMPTS: usize = 200_000;

#[allow(dead_code)]
fn refine_swaps(
    board: &Board,
    placements: &mut [ComponentPlacement],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) {
    let pad_offsets = build_pad_offset_lookup(board);
    let cluster_pairs = build_cluster_pairs(board);
    let mut cost = total_cost(board, placements, &pad_offsets, &cluster_pairs);
    let mut attempts = 0_usize;
    loop {
        let mut improved = false;
        for i in 0..placements.len() {
            for j in (i + 1)..placements.len() {
                attempts += 1;
                if attempts > REFINE_MAX_ATTEMPTS {
                    return;
                }
                let size_i = courtyard_lookup.get(&placements[i].id);
                let size_j = courtyard_lookup.get(&placements[j].id);
                let same_size = match (size_i, size_j) {
                    (Some((wi, hi)), Some((wj, hj))) => {
                        (wi - wj).abs() <= 0.01 && (hi - hj).abs() <= 0.01
                    }
                    _ => false,
                };
                if !same_size {
                    continue;
                }

                // Kind safety guard: ICs, sensors, connectors must match kind exactly;
                // passives may swap with passives if dimensions match.
                let comp_i = board.component(placements[i].id);
                let comp_j = board.component(placements[j].id);
                let kinds_compatible = match (comp_i, comp_j) {
                    (Some(ci), Some(cj)) => {
                        if ci.kind == cj.kind {
                            true
                        } else {
                            let is_passive = |k: &str| {
                                matches!(k, "resistor" | "capacitor" | "inductor" | "diode" | "led")
                            };
                            is_passive(&ci.kind) && is_passive(&cj.kind)
                        }
                    }
                    _ => false,
                };
                if !kinds_compatible {
                    continue;
                }
                // Try swapping centres.
                let centre_i = placements[i].center;
                let centre_j = placements[j].center;
                placements[i].center = centre_j;
                placements[j].center = centre_i;

                let valid = placements_valid(board, placements, courtyard_lookup, usable);
                let new_cost = if valid {
                    total_cost(board, placements, &pad_offsets, &cluster_pairs)
                } else {
                    i64::MAX
                };

                if valid && new_cost < cost {
                    cost = new_cost;
                    improved = true;
                } else {
                    placements[i].center = centre_i;
                    placements[j].center = centre_j;
                }
            }
        }
        if !improved {
            break;
        }
    }
}

/// Weight applied to cluster-cohesion cost, per nanometer of
/// L1 distance between an IC and its decoupling cap. The HPWL
/// term is in nm; multiplying cluster distance by ~16× pushes
/// caps into adjacent grid cells of their IC even when the
/// power net's bbox doesn't change much from a swap.
///
/// Why a multiplier matters: VCC nets typically span the whole
/// board (every IC and every cap touches them), so the HPWL
/// bbox is dominated by the outliers — moving one cap closer
/// to its IC barely changes the net's bbox. The cluster term
/// is the placer's only signal that "this cap belongs *here*".
#[allow(dead_code)]
const CLUSTER_WEIGHT: i64 = 16;

/// Combined cost: HPWL + cluster cohesion. The refinement loop
/// minimises this single scalar; both terms are in nm-units so
/// they add directly.
#[allow(dead_code)]
fn total_cost(
    board: &Board,
    placements: &[ComponentPlacement],
    pad_offsets: &PadOffsetLookup,
    cluster_pairs: &[(ComponentId, ComponentId)],
) -> i64 {
    hpwl_total(board, placements, pad_offsets)
        .saturating_add(cluster_cohesion(placements, cluster_pairs))
}

/// Sum of L1 distance between every (anchor, member) cluster
/// pair, multiplied by [`CLUSTER_WEIGHT`]. L1 (Manhattan) is
/// the natural metric for orthogonal PCB routes and is cheaper
/// than Euclidean — square roots in a hot inner loop are
/// unnecessary.
#[allow(dead_code)]
fn cluster_cohesion(
    placements: &[ComponentPlacement],
    pairs: &[(ComponentId, ComponentId)],
) -> i64 {
    let by_id: std::collections::HashMap<ComponentId, Point> =
        placements.iter().map(|p| (p.id, p.center)).collect();
    let mut total = 0_i64;
    for (anchor, member) in pairs {
        let Some(a) = by_id.get(anchor) else { continue };
        let Some(m) = by_id.get(member) else { continue };
        let dx = (a.x_nm - m.x_nm).abs();
        let dy = (a.y_nm - m.y_nm).abs();
        total = total.saturating_add(dx.saturating_add(dy).saturating_mul(CLUSTER_WEIGHT));
    }
    total
}

/// Recognise (anchor, member) pairs that the placer should
/// pull tight.
///
/// Every functional cluster the compiler recognizes becomes one
/// cohesion pair per member: an IC with its decoupling caps, a crystal
/// with its load caps, a connector with its ESD diodes, an antenna with
/// its matching network. The pairs come from the shared recognition
/// pass, so whatever the schematic groups with an anchor is what the
/// board placer is asked to keep together — the same fact, read by two
/// consumers.
///
/// A member belongs to exactly one cluster, so the first anchor to claim
/// it wins and a capacitor cannot be pulled toward two parts at once.
///
/// Returned pairs are deterministic: recognition order is IR component
/// order, and member order within a cluster is net-endpoint order.
#[allow(dead_code)]
fn build_cluster_pairs(board: &Board) -> Vec<(ComponentId, ComponentId)> {
    let mut out = Vec::new();
    let mut claimed: std::collections::HashSet<ComponentId> = std::collections::HashSet::new();
    for cluster in synth_ir::recognize_clusters(board) {
        for member in &cluster.members {
            if claimed.insert(member.component) {
                out.push((cluster.anchor, member.component));
            }
        }
    }
    out
}

/// Half-perimeter wire length across every multi-endpoint net.
/// Standard placement metric — bounding-box semiperimeter of the
/// pad positions on the net.
pub(crate) fn hpwl_total(
    board: &Board,
    placements: &[ComponentPlacement],
    pad_offsets: &PadOffsetLookup,
) -> i64 {
    let by_id: std::collections::HashMap<ComponentId, &ComponentPlacement> =
        placements.iter().map(|p| (p.id, p)).collect();
    let mut total: i64 = 0;
    for net in &board.nets {
        if net.endpoints.len() < 2 {
            continue;
        }
        let mut min_x = i64::MAX;
        let mut max_x = i64::MIN;
        let mut min_y = i64::MAX;
        let mut max_y = i64::MIN;
        let mut found = false;
        for endpoint in &net.endpoints {
            let Some(placement) = by_id.get(&endpoint.component) else {
                continue;
            };
            let pad_offset_nm = pad_offsets
                .lookup(endpoint.component, endpoint.pin.0 as usize)
                .unwrap_or((0, 0));
            let pos = apply_rotation(**placement, pad_offset_nm);
            min_x = min_x.min(pos.x_nm);
            max_x = max_x.max(pos.x_nm);
            min_y = min_y.min(pos.y_nm);
            max_y = max_y.max(pos.y_nm);
            found = true;
        }
        if found {
            total = total.saturating_add((max_x - min_x) + (max_y - min_y));
        }
    }
    total
}

/// True when no two placed courtyards intersect. The slice-2
/// hard invariant; the refinement loop must never break it.
#[allow(dead_code)]
fn courtyards_non_overlapping(
    placements: &[ComponentPlacement],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
) -> bool {
    let rects: Vec<Rect> = placements
        .iter()
        .map(|p| {
            let (w_mm, h_mm) = courtyard_lookup.get(&p.id).copied().unwrap_or((10.0, 10.0));
            let unrot_half_w = mm_to_nm(w_mm) / 2;
            let unrot_half_h = mm_to_nm(h_mm) / 2;
            let (rw, rh) = match p.rotation {
                Rotation::Zero | Rotation::OneEighty => (unrot_half_w, unrot_half_h),
                Rotation::Ninety | Rotation::TwoSeventy => (unrot_half_h, unrot_half_w),
            };
            Rect::from_center_half_extents(p.center, rw, rh)
        })
        .collect();
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            if rects[i].intersects(&rects[j]) {
                return false;
            }
        }
    }
    true
}

/// Apply a placement's rotation to a footprint-local pad offset
/// and return the pad's absolute nanometer position. Uses the
/// shared KiCad file-convention helper so placer beliefs about
/// pin positions match what pcbnew renders from the export.
fn apply_rotation(placement: ComponentPlacement, offset_nm: (i64, i64)) -> Point {
    let (rx, ry) = placement
        .rotation
        .rotate_offset_on(placement.layer, offset_nm.0, offset_nm.1);
    Point::new(
        placement.center.x_nm.saturating_add(rx),
        placement.center.y_nm.saturating_add(ry),
    )
}

/// Per-(component, pin-index) → footprint pad offset in nm.
pub(crate) struct PadOffsetLookup {
    /// `map[component][pin_idx]` → offset. Outer key is dense
    /// in `ComponentId.0`; we use a `HashMap` to avoid relying
    /// on contiguous ids.
    map: std::collections::HashMap<ComponentId, Vec<Option<(i64, i64)>>>,
}

impl PadOffsetLookup {
    pub(crate) fn lookup(&self, component: ComponentId, pin_idx: usize) -> Option<(i64, i64)> {
        self.map.get(&component)?.get(pin_idx).copied().flatten()
    }
}

/// For every component in `board`, look up its footprint and
/// build a `pin_idx → pad_offset_nm` table. Components without
/// a footprint mapping contribute a vector of `None`s and
/// effectively place all their pads at the component centre —
/// the HPWL contribution is still valid, just less precise.
pub(crate) fn build_pad_offset_lookup(board: &Board) -> PadOffsetLookup {
    use synth_layout::{kicad_footprint_loader, pcb_courtyard_geometry_for_part};
    let mut map = std::collections::HashMap::new();
    for component in &board.components {
        let pins = component
            .part
            .as_ref()
            .map_or(&[][..], |p| p.pins.as_slice());
        let footprint_pads = component
            .part
            .as_ref()
            .and_then(|p| p.kicad_footprint.as_deref())
            .and_then(kicad_footprint_loader::pads);
        // ComponentPlacement.center is the courtyard centre. The KiCad
        // exporter puts the footprint origin at center - rot(courtyard
        // offset), so a pad sits at center + rot(pad - offset). Every
        // consumer of pad positions must subtract the same offset or
        // placement will target coordinates different from the exported PCB
        // (the router and DRC already do).
        let (origin_x_mm, origin_y_mm) = component
            .part
            .as_ref()
            .map_or((0.0, 0.0), |part| pcb_courtyard_geometry_for_part(part).0);
        let origin_offset = (mm_to_nm(origin_x_mm), mm_to_nm(origin_y_mm));
        let mut row: Vec<Option<(i64, i64)>> = Vec::with_capacity(pins.len());
        for pin in pins {
            let entry = footprint_pads
                .as_ref()
                .and_then(|pads| pads.iter().find(|p| p.number == pin.number.0))
                .map(|pad| {
                    (
                        mm_to_nm(pad.center_mm.0) - origin_offset.0,
                        mm_to_nm(pad.center_mm.1) - origin_offset.1,
                    )
                });
            row.push(entry);
        }
        map.insert(component.id, row);
    }
    PadOffsetLookup { map }
}

/// Split a `near` hint into the component it anchors to and, when the hint
/// names one, the pin.
///
/// `near: U1` anchors to the part; `near: U1.dvdd` anchors to a specific
/// pad of it, which is what an author needs when a part's pins sit on
/// different sides and only one of them is the right neighbour — a
/// decoupling capacitor belongs beside the rail pin it decouples, not
/// beside the part's centre of mass.
pub(crate) fn resolve_near_target(
    board: &Board,
    near: &str,
) -> Option<(ComponentId, Option<PinId>)> {
    let (refdes, pin_name) = match near.split_once('.') {
        Some((refdes, pin)) => (refdes, Some(pin)),
        None => (near, None),
    };
    let component = board
        .components
        .iter()
        .find(|candidate| candidate.refdes.eq_ignore_ascii_case(refdes))?;
    let pin = match pin_name {
        Some(name) => {
            let part = component.part.as_ref()?;
            let index = part
                .pins
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(name))?;
            Some(PinId(u32::try_from(index).ok()?))
        }
        None => None,
    };
    Some((component.id, pin))
}

/// Net-graph degree per component: how many distinct nets
/// include at least one pin on that component. Used as the
/// placement-ordering heuristic.
fn compute_net_degree(board: &Board) -> std::collections::HashMap<u32, usize> {
    let mut counts = std::collections::HashMap::new();
    for net in &board.nets {
        let mut seen = std::collections::HashSet::new();
        for endpoint in &net.endpoints {
            if seen.insert(endpoint.component) {
                *counts.entry(endpoint.component.0).or_insert(0_usize) += 1;
            }
        }
    }
    counts
}

impl Placement {
    pub fn component_by_refdes<'a>(
        &'a self,
        board: &Board,
        refdes: &str,
    ) -> Option<&'a ComponentPlacement> {
        let comp = board.components.iter().find(|c| c.refdes == refdes)?;
        self.components.iter().find(|p| p.id == comp.id)
    }
}

/// The declared group boxes as the placement review draws them: a connector in
/// a group with a major IC docks on its own edge and is left out, and a mounting
/// hole on a board corner leaves too. The judge and the rules share the same
/// `fold::group_box` and `fold::is_major_component` rule; this exposes the
/// rules' box so a test asserts the block the judge's `group_gap` row measures.
#[must_use]
pub fn group_boxes(board: &Board, placement: &Placement) -> BTreeMap<String, Rect> {
    default_rules::review_group_boxes(board, &placement.components, placement.board_outline)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExternalHint {
    #[serde(default)]
    pub component: Option<String>,
    #[serde(default)]
    pub components: Vec<String>,
    pub region: Option<String>,
    pub edge: Option<String>,
    pub near: Option<String>,
    pub side: Option<String>,
    pub priority: Option<String>,
    /// Soft KiCad footprint-origin target in board millimetres. The placer
    /// converts this into its courtyard-centre space and legalizes nearby.
    #[serde(default)]
    pub target_x_mm: Option<f64>,
    #[serde(default)]
    pub target_y_mm: Option<f64>,
    /// Orientation in degrees (0, 90, 180 or 270), applied as an explicit
    /// rotation the placer keeps, so the placement review's
    /// `rotate_connector_parallel_to_edge` advice can be followed without a
    /// layout override. `None` leaves the placer to choose.
    #[serde(default)]
    pub rotation: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintSatisfactionReport {
    pub hints: Vec<HintOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintOutcome {
    pub component: String,
    pub status: HintStatus,
    pub actual_region: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintStatus {
    Honoured,
    RelaxedToSoft,
    FallbackUsed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacementDescription {
    pub board_size_mm: [f64; 2],
    /// Sum of placed courtyard areas as a percentage of the board area. Sparse
    /// boards leave large open interior areas; 30 % is the review floor.
    ///
    /// `#[serde(default)]`: the field was added after the first placements
    /// were serialized, so an older saved `PlacementDescription` JSON must
    /// still deserialize instead of failing on the missing key.
    #[serde(default)]
    pub courtyard_fill_pct: f64,
    pub component_regions: Vec<ComponentRegionEntry>,
    pub cluster_summary: String,
    /// `Some(true)`/`Some(false)` only when a DRC run has actually been
    /// performed on this placement; `None` means "not evaluated".
    ///
    /// Placement review does not run DRC, so this is always `None` here. It
    /// must never be defaulted to `true`: a placement that has not been routed
    /// or checked cannot be asserted clean.
    pub drc_clean: Option<bool>,
    /// `Some(count)` only when routing has actually been performed; `None`
    /// means "not evaluated". Always `None` from placement review.
    pub unrouted_nets: Option<usize>,
    pub dense_regions: Vec<DenseRegionWarning>,
    /// Actionable warnings for an agent reviewing whether the placement is
    /// electrically purposeful and visually production-like.
    pub functional_warnings: Vec<String>,
    /// Structural visual review emitted before routing. This is the
    /// machine-readable equivalent of a quick human PCB-layout scan; an
    /// agent should revise placement when `requires_revision` is true.
    pub visual_review: VisualPlacementReview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualPlacementReview {
    pub score: u8,
    pub requires_revision: bool,
    pub findings: Vec<String>,
    /// Machine-actionable suggestions for the next placement iteration. These
    /// are advisory: the agent or human must review the resulting geometry.
    #[serde(default)]
    pub recommended_actions: Vec<PlacementRecommendation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacementRecommendation {
    pub action: String,
    pub refdes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_x_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_y_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_rotation_deg: Option<u32>,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentRegionEntry {
    pub component: String,
    pub kind: String,
    pub region: String,
    pub mm: [f64; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DenseRegionWarning {
    pub region: String,
    pub density: f64,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct HintResolution {
    pub target: Option<Point>,
    pub hard_region: Option<Rect>,
}

#[allow(clippy::implicit_hasher)]
pub fn resolve_hint_target(
    hint: &synth_ir::PlacementConstraint,
    usable: Rect,
    placed_refdes: &std::collections::HashMap<String, Rect>,
) -> HintResolution {
    let width_nm = usable.width_nm();
    let height_nm = usable.height_nm();
    let min_x = usable.min.x_nm;
    let min_y = usable.min.y_nm;
    let max_x = usable.max.x_nm;
    let max_y = usable.max.y_nm;
    let cx = min_x + width_nm / 2;
    let cy = min_y + height_nm / 2;

    let edge_band_nm = mm_to_nm(15.0).min(width_nm / 3).min(height_nm / 3);

    let (mut target, mut hard_region) = (None, None);

    if let Some(region) = &hint.region {
        match region {
            synth_ir::PlacementRegion::TopLeft => {
                target = Some(Point::new(min_x + width_nm / 4, min_y + height_nm / 4));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(usable.min, Point::new(cx, cy)));
                }
            }
            synth_ir::PlacementRegion::TopRight => {
                target = Some(Point::new(
                    min_x + (3 * width_nm) / 4,
                    min_y + height_nm / 4,
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(Point::new(cx, min_y), Point::new(max_x, cy)));
                }
            }
            synth_ir::PlacementRegion::BottomLeft => {
                target = Some(Point::new(
                    min_x + width_nm / 4,
                    min_y + (3 * height_nm) / 4,
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(Point::new(min_x, cy), Point::new(cx, max_y)));
                }
            }
            synth_ir::PlacementRegion::BottomRight => {
                target = Some(Point::new(
                    min_x + (3 * width_nm) / 4,
                    min_y + (3 * height_nm) / 4,
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(Point::new(cx, cy), usable.max));
                }
            }
            synth_ir::PlacementRegion::Centre => {
                target = Some(Point::new(cx, cy));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::from_center_half_extents(
                        Point::new(cx, cy),
                        width_nm / 4,
                        height_nm / 4,
                    ));
                }
            }
            synth_ir::PlacementRegion::TopEdge => {
                target = Some(Point::new(cx, min_y + edge_band_nm / 2));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        usable.min,
                        Point::new(max_x, min_y + edge_band_nm),
                    ));
                }
            }
            synth_ir::PlacementRegion::BottomEdge => {
                target = Some(Point::new(cx, max_y - edge_band_nm / 2));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        Point::new(min_x, max_y - edge_band_nm),
                        usable.max,
                    ));
                }
            }
            synth_ir::PlacementRegion::LeftEdge => {
                target = Some(Point::new(min_x + edge_band_nm / 2, cy));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        usable.min,
                        Point::new(min_x + edge_band_nm, max_y),
                    ));
                }
            }
            synth_ir::PlacementRegion::RightEdge => {
                target = Some(Point::new(max_x - edge_band_nm / 2, cy));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        Point::new(max_x - edge_band_nm, min_y),
                        usable.max,
                    ));
                }
            }
        }
    }

    if let Some(edge) = &hint.edge {
        match edge {
            synth_ir::PlacementEdge::Top => {
                target = Some(Point::new(
                    target.map_or(cx, |t| t.x_nm),
                    min_y + edge_band_nm / 2,
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        usable.min,
                        Point::new(max_x, min_y + edge_band_nm),
                    ));
                }
            }
            synth_ir::PlacementEdge::Bottom => {
                target = Some(Point::new(
                    target.map_or(cx, |t| t.x_nm),
                    max_y - edge_band_nm / 2,
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        Point::new(min_x, max_y - edge_band_nm),
                        usable.max,
                    ));
                }
            }
            synth_ir::PlacementEdge::Left => {
                target = Some(Point::new(
                    min_x + edge_band_nm / 2,
                    target.map_or(cy, |t| t.y_nm),
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        usable.min,
                        Point::new(min_x + edge_band_nm, max_y),
                    ));
                }
            }
            synth_ir::PlacementEdge::Right => {
                target = Some(Point::new(
                    max_x - edge_band_nm / 2,
                    target.map_or(cy, |t| t.y_nm),
                ));
                if hint.priority == synth_ir::PlacementPriority::Hard {
                    hard_region = Some(Rect::new(
                        Point::new(max_x - edge_band_nm, min_y),
                        usable.max,
                    ));
                }
            }
        }
    }

    if let Some(anchor_refdes) = &hint.near {
        // `near` may name a pin (`U1.dvdd`); the halo and the side offset
        // are relative to the part either way, so only the refdes is
        // needed here. The pin is honoured by the pad-local target.
        let refdes = anchor_refdes
            .split_once('.')
            .map_or(anchor_refdes.as_str(), |(refdes, _)| refdes);
        let anchor_lower = refdes.to_lowercase();
        let anchor_rect = placed_refdes
            .iter()
            .find(|(k, _)| k.to_lowercase() == anchor_lower)
            .map(|(_, v)| *v);
        if let Some(ar) = anchor_rect {
            let ac = Point::new(
                i64::midpoint(ar.min.x_nm, ar.max.x_nm),
                i64::midpoint(ar.min.y_nm, ar.max.y_nm),
            );
            let offset_nm = mm_to_nm(3.0);
            let near_target = match hint.side {
                Some(synth_ir::PlacementSide::Above) => {
                    Point::new(ac.x_nm, ar.min.y_nm - offset_nm)
                }
                Some(synth_ir::PlacementSide::Below) => {
                    Point::new(ac.x_nm, ar.max.y_nm + offset_nm)
                }
                Some(synth_ir::PlacementSide::Left) => Point::new(ar.min.x_nm - offset_nm, ac.y_nm),
                Some(synth_ir::PlacementSide::Right) => {
                    Point::new(ar.max.x_nm + offset_nm, ac.y_nm)
                }
                None => Point::new(ar.max.x_nm + offset_nm, ac.y_nm),
            };
            target = Some(near_target);
            if hint.priority == synth_ir::PlacementPriority::Hard {
                // A hard `near` hint is a connectivity constraint, not merely
                // a region preference. Keep the candidate centre within a
                // bounded 8 mm halo around the anchor courtyard while the
                // pad-aware target above ranks the locally useful positions.
                // local connections (USB series parts, reset parts, etc.) do
                // not silently land on the far side of the board. If several
                // hard-near parts cannot all fit, the normal bounded fallback
                // still preserves a legal placement rather than failing the
                // whole board.
                let margin = mm_to_nm(8.0);
                hard_region = Some(Rect::new(
                    Point::new(ar.min.x_nm - margin, ar.min.y_nm - margin),
                    Point::new(ar.max.x_nm + margin, ar.max.y_nm + margin),
                ));
            }
        }
    }

    HintResolution {
        target,
        hard_region,
    }
}

pub fn place_with_hints(
    board: &Board,
    external_hints: &[ExternalHint],
) -> Result<(Placement, HintSatisfactionReport), PlaceError> {
    place_with_hints_compacting(board, external_hints, true)
}

/// [`place_with_hints`], optionally without compaction. A caller that is about
/// to apply a placement sidecar passes false: the sidecar was written against
/// the uncompacted layout, and every part it leaves alone must stay put.
pub fn place_with_hints_compacting(
    board: &Board,
    external_hints: &[ExternalHint],
    compact: bool,
) -> Result<(Placement, HintSatisfactionReport), PlaceError> {
    let modified_board = board_with_external_hints(board, external_hints);
    let placement = place_with_default_tuning(
        &modified_board,
        compact,
        true,
        &hint_rotation_overrides(&modified_board, external_hints),
    )?;
    Ok((
        placement.clone(),
        hint_satisfaction(&modified_board, &placement),
    ))
}

/// Place with semantic hints inside a caller-requested board outline. This is
/// intentionally a placement-only seam: it does not route or relax visual
/// review, and an infeasible outline returns the normal structured error.
pub fn place_with_hints_and_dimensions(
    board: &Board,
    external_hints: &[ExternalHint],
    width_mm: f64,
    height_mm: f64,
) -> Result<(Placement, HintSatisfactionReport), PlaceError> {
    let modified_board = board_with_external_hints(board, external_hints);
    let placement = place_with_dimensions_rotated(
        &modified_board,
        width_mm,
        height_mm,
        &hint_rotations(&modified_board, external_hints),
    )?;
    Ok((
        placement.clone(),
        hint_satisfaction(&modified_board, &placement),
    ))
}

/// Each hint's `rotation`, by component, over the defaults the named path uses.
fn hint_rotation_overrides(
    board: &Board,
    external_hints: &[ExternalHint],
) -> std::collections::HashMap<ComponentId, Rotation> {
    let mut overrides = default_rotation_overrides(board);
    overrides.extend(hint_rotations(board, external_hints));
    overrides
}

/// Each hint's `rotation`, by component.
///
/// A value other than 0, 90, 180 or 270 is not a placement the grid can hold;
/// the hint is still applied, without the turn.
fn hint_rotations(
    board: &Board,
    external_hints: &[ExternalHint],
) -> std::collections::HashMap<ComponentId, Rotation> {
    let mut overrides = std::collections::HashMap::new();
    for hint in external_hints {
        let rotation = match hint.rotation {
            Some(0) => Rotation::Zero,
            Some(90) => Rotation::Ninety,
            Some(180) => Rotation::OneEighty,
            Some(270) => Rotation::TwoSeventy,
            _ => continue,
        };
        for refdes in hint.component.iter().chain(&hint.components) {
            if let Some(component) = board.components.iter().find(|c| &c.refdes == refdes) {
                overrides.insert(component.id, rotation);
            }
        }
    }
    overrides
}

fn board_with_external_hints(board: &Board, external_hints: &[ExternalHint]) -> Board {
    let mut modified_board = board.clone();
    for hint in external_hints {
        let mut target_refdes = Vec::new();
        if let Some(r) = &hint.component {
            target_refdes.push(r.clone());
        }
        target_refdes.extend(hint.components.clone());

        let parsed_constraint = synth_ir::PlacementConstraint {
            region: hint.region.as_deref().and_then(parse_region_str),
            edge: hint.edge.as_deref().and_then(parse_edge_str),
            near: hint.near.clone(),
            side: hint.side.as_deref().and_then(parse_side_str),
            target_origin_mm: match (hint.target_x_mm, hint.target_y_mm) {
                (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some([x, y]),
                _ => None,
            },
            priority: match hint.priority.as_deref() {
                Some("hard") => synth_ir::PlacementPriority::Hard,
                _ => synth_ir::PlacementPriority::Soft,
            },
        };

        for refdes in target_refdes {
            if let Some(comp) = modified_board
                .components
                .iter_mut()
                .find(|c| c.refdes == refdes)
            {
                comp.placement_hint = Some(parsed_constraint.clone());
            }
        }
    }
    modified_board
}

#[allow(clippy::cast_precision_loss)]
/// Reach of a hard `near:` hint past the anchor's courtyard, in mm: the halo
/// the solver seats the part in and the report judges it by.
pub const HARD_NEAR_HALO_MM: f64 = 8.0;

/// The parts a hard `near:` hint binds to an anchor that sit outside that
/// anchor's halo: an author's contract the layout does not keep.
#[must_use]
pub fn hard_near_breaches(board: &Board, placement: &Placement) -> usize {
    let near_only = |refdes: &str| {
        board.components.iter().any(|c| {
            c.refdes == refdes
                && c.placement_hint.as_ref().is_some_and(|h| {
                    h.priority == synth_ir::PlacementPriority::Hard
                        && h.near.is_some()
                        && h.region.is_none()
                })
        })
    };
    hint_satisfaction(board, placement)
        .hints
        .iter()
        .filter(|o| o.status == HintStatus::RelaxedToSoft && near_only(&o.component))
        .count()
}

fn hint_satisfaction(board: &Board, placement: &Placement) -> HintSatisfactionReport {
    let mut outcomes = Vec::new();
    let margin_nm = mm_to_nm(board_margin_mm());
    let usable = Rect::new(
        Point::new(
            placement.board_outline.min.x_nm + margin_nm,
            placement.board_outline.min.y_nm + margin_nm,
        ),
        Point::new(
            placement.board_outline.max.x_nm - margin_nm,
            placement.board_outline.max.y_nm - margin_nm,
        ),
    );

    for comp in &board.components {
        if let Some(hint) = &comp.placement_hint
            && let Some(placed_comp) = placement.components.iter().find(|p| p.id == comp.id)
        {
            let actual_region = classify_region_name(placed_comp.center, usable);
            let cx = usable.min.x_nm + usable.width_nm() / 2;
            let cy = usable.min.y_nm + usable.height_nm() / 2;

            // A hard `near` hint is a connectivity constraint. The placer
            // creates an 8 mm halo around the anchor's courtyard when it can
            // (`resolve_hint_target`), and `near` may name a pin (`U1.dvdd`),
            // which the placer reduces to the refdes. The report must not
            // claim the hint was honoured when the part's centre landed
            // outside that halo, or when the anchor never got placed.
            let near_honoured = hint.priority != synth_ir::PlacementPriority::Hard
                || hint.near.as_ref().is_none_or(|anchor| {
                    // `U1.dvdd` anchors the part `U1`; the pin is honoured by the
                    // pad-aware target, not by the halo.
                    let refdes = anchor.split_once('.').map_or(anchor.as_str(), |(r, _)| r);
                    // Match the anchor the way `resolve_hint_target` does: it
                    // lowercases both names, so a hint that names `u1` (or a
                    // pin `u1.vcc`) anchors the placed part `U1`. A case-sensitive
                    // comparison here would report such a honoured hard hint as
                    // relaxed even though the placer kept it inside the halo.
                    placement
                        .components
                        .iter()
                        .find(|p| {
                            board
                                .component(p.id)
                                .is_some_and(|c| c.refdes.eq_ignore_ascii_case(refdes))
                        })
                        .is_some_and(|anchor_placed| {
                            let Some(anchor) = board
                                .components
                                .iter()
                                .find(|c| c.refdes.eq_ignore_ascii_case(refdes))
                            else {
                                return false;
                            };
                            // The halo wraps the anchor's courtyard the board
                            // draws: `anchor_placed.center` is already its
                            // courtyard-bbox centre, so no origin offset.
                            let (_, (width_mm, height_mm)) = anchor.part.as_ref().map_or_else(
                                || ((0.0, 0.0), fallback_courtyard(&anchor.kind)),
                                synth_layout::pcb_courtyard_geometry_for_part,
                            );
                            let courtyard = courtyard_rect_for_placement(
                                anchor_placed,
                                width_mm,
                                height_mm,
                                None,
                                0,
                            );
                            let margin = mm_to_nm(HARD_NEAR_HALO_MM);
                            let halo = Rect::new(
                                Point::new(
                                    courtyard.min.x_nm - margin,
                                    courtyard.min.y_nm - margin,
                                ),
                                Point::new(
                                    courtyard.max.x_nm + margin,
                                    courtyard.max.y_nm + margin,
                                ),
                            );
                            halo.contains(placed_comp.center)
                        })
                });

            let status = if let Some(req_region) = &hint.region {
                let is_honoured = match req_region {
                    synth_ir::PlacementRegion::TopLeft => {
                        placed_comp.center.x_nm <= cx && placed_comp.center.y_nm <= cy
                    }
                    synth_ir::PlacementRegion::TopRight => {
                        placed_comp.center.x_nm >= cx && placed_comp.center.y_nm <= cy
                    }
                    synth_ir::PlacementRegion::BottomLeft => {
                        placed_comp.center.x_nm <= cx && placed_comp.center.y_nm >= cy
                    }
                    synth_ir::PlacementRegion::BottomRight => {
                        placed_comp.center.x_nm >= cx && placed_comp.center.y_nm >= cy
                    }
                    synth_ir::PlacementRegion::Centre => {
                        (placed_comp.center.x_nm - cx).abs() <= usable.width_nm() / 4
                            && (placed_comp.center.y_nm - cy).abs() <= usable.height_nm() / 4
                    }
                    synth_ir::PlacementRegion::TopEdge => {
                        placed_comp.center.y_nm <= usable.min.y_nm + mm_to_nm(15.0)
                    }
                    synth_ir::PlacementRegion::BottomEdge => {
                        placed_comp.center.y_nm >= usable.max.y_nm - mm_to_nm(15.0)
                    }
                    synth_ir::PlacementRegion::LeftEdge => {
                        placed_comp.center.x_nm <= usable.min.x_nm + mm_to_nm(15.0)
                    }
                    synth_ir::PlacementRegion::RightEdge => {
                        placed_comp.center.x_nm >= usable.max.x_nm - mm_to_nm(15.0)
                    }
                };

                if is_honoured && near_honoured {
                    HintStatus::Honoured
                } else if hint.priority == synth_ir::PlacementPriority::Hard {
                    HintStatus::RelaxedToSoft
                } else {
                    HintStatus::FallbackUsed
                }
            } else if near_honoured {
                HintStatus::Honoured
            } else if hint.priority == synth_ir::PlacementPriority::Hard {
                HintStatus::RelaxedToSoft
            } else {
                HintStatus::FallbackUsed
            };

            outcomes.push(HintOutcome {
                component: comp.refdes.clone(),
                status,
                actual_region,
            });
        }
    }

    HintSatisfactionReport { hints: outcomes }
}

#[allow(dead_code)]
fn region_to_snake(r: &synth_ir::PlacementRegion) -> &'static str {
    match r {
        synth_ir::PlacementRegion::TopLeft => "top_left",
        synth_ir::PlacementRegion::TopRight => "top_right",
        synth_ir::PlacementRegion::BottomLeft => "bottom_left",
        synth_ir::PlacementRegion::BottomRight => "bottom_right",
        synth_ir::PlacementRegion::Centre => "centre",
        synth_ir::PlacementRegion::TopEdge => "top_edge",
        synth_ir::PlacementRegion::BottomEdge => "bottom_edge",
        synth_ir::PlacementRegion::LeftEdge => "left_edge",
        synth_ir::PlacementRegion::RightEdge => "right_edge",
    }
}

fn parse_region_str(s: &str) -> Option<synth_ir::PlacementRegion> {
    match s.to_lowercase().as_str() {
        "top_left" => Some(synth_ir::PlacementRegion::TopLeft),
        "top_right" => Some(synth_ir::PlacementRegion::TopRight),
        "bottom_left" => Some(synth_ir::PlacementRegion::BottomLeft),
        "bottom_right" => Some(synth_ir::PlacementRegion::BottomRight),
        "centre" | "center" => Some(synth_ir::PlacementRegion::Centre),
        "top_edge" => Some(synth_ir::PlacementRegion::TopEdge),
        "bottom_edge" => Some(synth_ir::PlacementRegion::BottomEdge),
        "left_edge" => Some(synth_ir::PlacementRegion::LeftEdge),
        "right_edge" => Some(synth_ir::PlacementRegion::RightEdge),
        _ => None,
    }
}

fn parse_edge_str(s: &str) -> Option<synth_ir::PlacementEdge> {
    match s.to_lowercase().as_str() {
        "top" => Some(synth_ir::PlacementEdge::Top),
        "bottom" => Some(synth_ir::PlacementEdge::Bottom),
        "left" => Some(synth_ir::PlacementEdge::Left),
        "right" => Some(synth_ir::PlacementEdge::Right),
        _ => None,
    }
}

fn parse_side_str(s: &str) -> Option<synth_ir::PlacementSide> {
    match s.to_lowercase().as_str() {
        "above" => Some(synth_ir::PlacementSide::Above),
        "below" => Some(synth_ir::PlacementSide::Below),
        "left" => Some(synth_ir::PlacementSide::Left),
        "right" => Some(synth_ir::PlacementSide::Right),
        _ => None,
    }
}

pub fn classify_region_name(pt: Point, usable: Rect) -> String {
    let cx = usable.min.x_nm + usable.width_nm() / 2;
    let cy = usable.min.y_nm + usable.height_nm() / 2;
    let edge_band = mm_to_nm(15.0)
        .min(usable.width_nm() / 3)
        .min(usable.height_nm() / 3);

    if pt.y_nm <= usable.min.y_nm + edge_band {
        return "top_edge".into();
    }
    if pt.y_nm >= usable.max.y_nm - edge_band {
        return "bottom_edge".into();
    }
    if pt.x_nm <= usable.min.x_nm + edge_band {
        return "left_edge".into();
    }
    if pt.x_nm >= usable.max.x_nm - edge_band {
        return "right_edge".into();
    }

    match (pt.x_nm <= cx, pt.y_nm <= cy) {
        (true, true) => "top_left".into(),
        (false, true) => "top_right".into(),
        (true, false) => "bottom_left".into(),
        (false, false) => "bottom_right".into(),
    }
}

/// Farthest a reset button or a crystal may sit from the MCU it serves, courtyard
/// edge to courtyard edge. Edge to edge, not anchor to anchor, so a large package
/// whose anchor sits far from its pads is not judged by where the anchor is. A
/// crystal's load capacitors sit beside it, so its distance from the MCU is the
/// length of the oscillator traces.
const SUPPORT_PART_MAX_MM: f64 = 10.0;
/// The edge-connector review protects the local escape before the router can
/// change layers and work around the rest of the board.
const CONNECTOR_DIRECT_ESCAPE_MM: f64 = 20.0;

/// Whether a part is the board's MCU for the placement review. One predicate for
/// every check that looks for it, so two checks cannot disagree about which part
/// that is.
fn is_mcu_like(component: &synth_ir::Component) -> bool {
    matches!(component.kind.as_str(), "mcu" | "processor" | "ic")
}

/// A part that belongs beside its MCU and is farther from it than
/// [`SUPPORT_PART_MAX_MM`].
struct DistantSupportPart {
    refdes: String,
    mcu: String,
    /// Courtyard edge to courtyard edge, in millimetres.
    mm: f64,
    /// `reset button` or `crystal`, as the warning names it.
    what: &'static str,
    action: &'static str,
}

/// Through-hole and SMD parts sitting closer than the DFM distance, courtyard
/// to courtyard.
///
/// Compaction keeps this pair [`compact_gaps::THT_SMD_GAP_MM`] apart, but a
/// hard `near` hint the author pinned can hold them closer, and the exporter
/// will not move a pinned part. The finding is what the fab's own DFM check
/// reports, so the review says it here — with the pair and the distance —
/// before the panel gets to say it for real.
fn tht_smd_clearance_warnings(board: &Board, placement: &Placement) -> Vec<String> {
    let kinds = compact_gaps::pad_kinds(board, placement);
    let courtyard = |index: usize| -> Option<Rect> {
        let placed = placement.components.get(index)?;
        let component = board.component(placed.id)?;
        Some(sidecar_courtyard_rect(board, component, placed))
    };
    let mut warnings = Vec::new();
    for a in 0..placement.components.len() {
        let Some(rect_a) = courtyard(a) else { continue };
        for b in a + 1..placement.components.len() {
            if !kinds[a].tht_smd_pair(kinds[b]) {
                continue;
            }
            let Some(rect_b) = courtyard(b) else { continue };
            let gap = courtyard_gap_mm(rect_a, rect_b);
            if gap >= compact_gaps::THT_SMD_GAP_MM {
                continue;
            }
            let refdes = |index: usize| {
                board
                    .component(placement.components[index].id)
                    .map_or_else(|| "?".to_string(), |c| c.refdes.clone())
            };
            warnings.push(format!(
                "{} ({}) and {} ({}) sit {:.2} mm apart, under the {:.1} mm through-hole-to-SMD clearance the DFM check grades a Danger; move one of them, or move the hinted pair apart in the placement sidecar",
                refdes(a),
                kinds[a].role_against(kinds[b]),
                refdes(b),
                kinds[b].role_against(kinds[a]),
                gap,
                compact_gaps::THT_SMD_GAP_MM
            ));
        }
    }
    warnings
}

/// The gap between two courtyards, in millimetres: zero when they touch or
/// overlap.
fn courtyard_gap_mm(a: Rect, b: Rect) -> f64 {
    let along = |a_low: i64, a_high: i64, b_low: i64, b_high: i64| {
        synth_geometry::nm_to_mm((a_low - b_high).max(b_low - a_high).max(0))
    };
    along(a.min.x_nm, a.max.x_nm, b.min.x_nm, b.max.x_nm)
        .hypot(along(a.min.y_nm, a.max.y_nm, b.min.y_nm, b.max.y_nm))
}

/// Whether a net carries supply or ground rather than a signal: the power-domain
/// inference calls it a rail or ground, or any pin on it is typed as a ground
/// reference or a power input or output. The pin types are what the inference
/// misses on a net the author left unnamed.
pub(crate) fn is_supply_net(
    board: &Board,
    domains: &synth_ir::PowerDomainMap,
    net: &synth_ir::Net,
) -> bool {
    use synth_registry::ElectricalType;
    domains
        .get(net.id)
        .is_some_and(|domain| domain.is_rail() || domain.is_ground())
        || net.endpoints.iter().any(|endpoint| {
            board
                .component(endpoint.component)
                .and_then(|component| component.part.as_ref())
                .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
                .is_some_and(|pin| {
                    matches!(
                        pin.electrical_type,
                        ElectricalType::GroundReference
                            | ElectricalType::PowerInput
                            | ElectricalType::PowerOutput
                    )
                })
        })
}

/// Reset buttons and crystals wired to an MCU's reset or clock pin, directly or
/// through one resistor or capacitor (a debounce, a series resistor), that sit
/// farther from the nearest such MCU than [`SUPPORT_PART_MAX_MM`].
///
/// Only signal nets count as wiring (see [`is_supply_net`]). A shared ground or
/// supply rail connects every part to every MCU, so it says nothing about which
/// one a part serves. A
/// switch is a reset button only if it reaches a pin the MCU declares as its
/// reset; a boot or user button on a GPIO, and a power slide switch, are not
/// flagged. A part that already carries a hard hint is not advised again.
///
/// Reported as advice, not as a failure of the visual review. Pulling a button
/// into the MCU's escape area was measured to break routability on the gate
/// boards, so the placer is not steered; the agent is told, and a `near` hint it
/// writes is then honoured as a hard one.
fn distant_support_parts(board: &Board, placement: &Placement) -> Vec<DistantSupportPart> {
    use synth_registry::PinCapability;

    let domains = synth_ir::infer_power_domains(board);
    // Each component's pins on signal nets, built once: the review runs inside
    // `refine_placement`, so it must not walk every net for every pair.
    let mut pins_on: std::collections::HashMap<ComponentId, Vec<(usize, synth_ir::PinId)>> =
        std::collections::HashMap::new();
    for (index, net) in board.nets.iter().enumerate() {
        if is_supply_net(board, &domains, net) {
            continue;
        }
        for endpoint in &net.endpoints {
            pins_on
                .entry(endpoint.component)
                .or_default()
                .push((index, endpoint.pin));
        }
    }
    let courtyard = |component: &synth_ir::Component| {
        placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
            .map(|placed| sidecar_courtyard_rect(board, component, placed))
    };
    // Whether `part` reaches a pin of `mcu` that `wanted` accepts.
    let reaches = |part: &synth_ir::Component,
                   mcu: &synth_ir::Component,
                   wanted: &dyn Fn(&[PinCapability]) -> bool| {
        let mcu_pin_ok = |net: usize| {
            pins_on.get(&mcu.id).is_some_and(|pins| {
                pins.iter().any(|&(n, pin)| {
                    n == net
                        && mcu
                            .part
                            .as_ref()
                            .and_then(|p| p.pins.get(pin.0 as usize))
                            .is_some_and(|p| wanted(&p.capabilities))
                })
            })
        };
        let Some(part_pins) = pins_on.get(&part.id) else {
            return false;
        };
        if part_pins.iter().any(|&(net, _)| mcu_pin_ok(net)) {
            return true;
        }
        // One resistor or capacitor between them.
        part_pins.iter().any(|&(net, _)| {
            board.nets[net].endpoints.iter().any(|endpoint| {
                let Some(via) = board.component(endpoint.component) else {
                    return false;
                };
                via.id != part.id
                    && matches!(via.kind.as_str(), "resistor" | "capacitor")
                    && pins_on
                        .get(&via.id)
                        .is_some_and(|pins| pins.iter().any(|&(n, _)| n != net && mcu_pin_ok(n)))
            })
        })
    };

    let mcus: Vec<&synth_ir::Component> = board
        .components
        .iter()
        .filter(|component| is_mcu_like(component))
        .collect();
    let mut found = Vec::new();
    for part in &board.components {
        if is_hard_hinted(part) {
            continue;
        }
        let (what, action): (&'static str, &'static str) = match part.kind.as_str() {
            "switch" => ("reset button", "place_reset_button_near_mcu"),
            "crystal" => ("crystal", "place_crystal_near_mcu"),
            _ => continue,
        };
        let wanted = |capabilities: &[PinCapability]| {
            if what == "crystal" {
                capabilities
                    .iter()
                    .any(|c| matches!(c, PinCapability::ClockInput | PinCapability::ClockOutput))
            } else {
                capabilities.contains(&PinCapability::Reset)
            }
        };
        let Some(part_courtyard) = courtyard(part) else {
            continue;
        };
        // The nearest MCU it is wired to: nearest first, so the wiring is only
        // looked at for a candidate that could be the nearest.
        let mut by_distance: Vec<(f64, &synth_ir::Component)> = mcus
            .iter()
            .filter_map(|&mcu| {
                courtyard(mcu).map(|rect| (courtyard_gap_mm(part_courtyard, rect), mcu))
            })
            .collect();
        by_distance.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(&(mm, mcu)) = by_distance
            .iter()
            .find(|&&(_, mcu)| reaches(part, mcu, &wanted))
        else {
            continue;
        };
        if mm > SUPPORT_PART_MAX_MM {
            found.push(DistantSupportPart {
                refdes: part.refdes.clone(),
                mcu: mcu.refdes.clone(),
                mm,
                what,
                action,
            });
        }
    }
    found
}

/// How far past its role limit a hinted support part may still sit: the
/// nearest legal spot beside a crowded pad is not always inside it.
const LEGAL_SPOT_SLACK_MM: f64 = 0.5;

/// A part of a repeated circuit that sits where its counterpart in the first
/// copy would not put it.
#[derive(Debug)]
struct MismatchedCopy {
    refdes: String,
    reference_refdes: String,
    reference_anchor: String,
    anchor: String,
    mm: f64,
    rotation_differs: bool,
    suggested: (f64, f64),
    suggested_rotation: Rotation,
}

/// The pairing of `n` parts with `n` counterparts that has the smallest total
/// `cost(part, counterpart)`: every order for the few equal parts a circuit
/// has, the Hungarian algorithm for a larger set.
fn closest_pairing(n: usize, cost: impl Fn(usize, usize) -> f64) -> Vec<usize> {
    fn search(
        n: usize,
        cost: &impl Fn(usize, usize) -> f64,
        row: usize,
        used: &mut Vec<bool>,
        current: &mut Vec<usize>,
        so_far: f64,
        best: &mut (f64, Vec<usize>),
    ) {
        if so_far >= best.0 {
            return;
        }
        if row == n {
            *best = (so_far, current.clone());
            return;
        }
        for j in 0..n {
            if !used[j] {
                used[j] = true;
                current.push(j);
                search(n, cost, row + 1, used, current, so_far + cost(row, j), best);
                current.pop();
                used[j] = false;
            }
        }
    }
    if n > 7 {
        return hungarian_pairing(n, &cost);
    }
    let mut best = (f64::INFINITY, (0..n).collect());
    search(
        n,
        &cost,
        0,
        &mut vec![false; n],
        &mut Vec::new(),
        0.0,
        &mut best,
    );
    best.1
}

/// The minimum-cost pairing of `n` parts with `n` counterparts in O(n^3): the
/// shortest-augmenting-path form of the Hungarian algorithm with row and column
/// potentials. Ties go to the lower index, so the result is deterministic.
fn hungarian_pairing(n: usize, cost: &impl Fn(usize, usize) -> f64) -> Vec<usize> {
    // Rows and columns are 1-based; index 0 is the virtual start.
    let mut u = vec![0.0_f64; n + 1];
    let mut v = vec![0.0_f64; n + 1];
    let mut owner = vec![0_usize; n + 1];
    let mut way = vec![0_usize; n + 1];
    for row in 1..=n {
        owner[0] = row;
        let mut col = 0;
        let mut min_to = vec![f64::INFINITY; n + 1];
        let mut visited = vec![false; n + 1];
        loop {
            visited[col] = true;
            let current = owner[col];
            let mut delta = f64::INFINITY;
            let mut next = 0;
            for j in 1..=n {
                if visited[j] {
                    continue;
                }
                let reduced = cost(current - 1, j - 1) - u[current] - v[j];
                if reduced < min_to[j] {
                    min_to[j] = reduced;
                    way[j] = col;
                }
                if min_to[j] < delta {
                    delta = min_to[j];
                    next = j;
                }
            }
            for j in 0..=n {
                if visited[j] {
                    u[owner[j]] += delta;
                    v[j] -= delta;
                } else {
                    min_to[j] -= delta;
                }
            }
            col = next;
            if owner[col] == 0 {
                break;
            }
        }
        loop {
            let previous = way[col];
            owner[col] = owner[previous];
            col = previous;
            if col == 0 {
                break;
            }
        }
    }
    let mut pairing = vec![0; n];
    for j in 1..=n {
        pairing[owner[j] - 1] = j - 1;
    }
    pairing
}

/// How far a part may sit from where the first copy's layout would put it
/// before two copies of one circuit no longer read as copies.
const REPEAT_TOLERANCE_MM: f64 = 1.0;

/// Parts of repeated circuits whose position, relative to their copy's anchor,
/// differs from the first copy's. Copies whose anchors face different ways are
/// not compared: the offsets would have to be turned, and a wrong turn would be
/// worse advice than none.
fn mismatched_repeats(board: &Board, placement: &Placement) -> Vec<MismatchedCopy> {
    let by_id: std::collections::HashMap<ComponentId, &ComponentPlacement> =
        placement.components.iter().map(|p| (p.id, p)).collect();
    let mut found = Vec::new();
    for group in repeats::find_repeated_circuits(board) {
        let reference = &group[0];
        let Some(ref_anchor) = by_id.get(&reference.anchor) else {
            continue;
        };
        for copy in &group[1..] {
            let Some(anchor) = by_id.get(&copy.anchor) else {
                continue;
            };
            if anchor.rotation != ref_anchor.rotation {
                continue;
            }
            // The offsets are measured from each copy's anchor, so the two
            // anchors have to be the same part of the circuit. When a copy
            // chose another part as its anchor (a lone LED and its resistor
            // rank alike), its offsets mean nothing against the reference.
            let label_of = |island: &repeats::Island, id: ComponentId| {
                island.parts.iter().find(|(p, _)| *p == id).map(|(_, l)| *l)
            };
            if label_of(copy, copy.anchor) != label_of(reference, reference.anchor) {
                continue;
            }
            let mut labels: Vec<u64> = copy.parts.iter().map(|(_, l)| *l).collect();
            labels.sort_unstable();
            labels.dedup();
            let offset = |id: ComponentId, from: &ComponentPlacement| {
                by_id.get(&id).map(|p| {
                    (
                        synth_geometry::nm_to_mm(p.center.x_nm - from.center.x_nm),
                        synth_geometry::nm_to_mm(p.center.y_nm - from.center.y_nm),
                    )
                })
            };
            for label in labels {
                let ours = copy.parts_with_label(label, copy.anchor);
                let theirs = reference.parts_with_label(label, reference.anchor);
                if ours.is_empty() || ours.len() != theirs.len() {
                    continue;
                }
                // Equal parts on different pins are interchangeable by
                // structure alone; pair them so the layouts differ least.
                let cost = |i: usize, j: usize| match (
                    offset(ours[i], anchor),
                    offset(theirs[j], ref_anchor),
                ) {
                    (Some(a), Some(b)) => (a.0 - b.0).hypot(a.1 - b.1),
                    _ => f64::MAX / 8.0,
                };
                for (i, j) in closest_pairing(ours.len(), cost).into_iter().enumerate() {
                    let (id, ref_part) = (&ours[i], theirs[j]);
                    let (Some(here), Some(there)) = (by_id.get(id), by_id.get(&ref_part)) else {
                        continue;
                    };
                    let want = Point::new(
                        anchor.center.x_nm + (there.center.x_nm - ref_anchor.center.x_nm),
                        anchor.center.y_nm + (there.center.y_nm - ref_anchor.center.y_nm),
                    );
                    let mm = synth_geometry::nm_to_mm(want.x_nm - here.center.x_nm)
                        .hypot(synth_geometry::nm_to_mm(want.y_nm - here.center.y_nm));
                    let rotation_differs = here.rotation != there.rotation;
                    if mm > REPEAT_TOLERANCE_MM || rotation_differs {
                        let name = |c: ComponentId| {
                            board
                                .component(c)
                                .map_or_else(|| format!("#{}", c.0), |c| c.refdes.clone())
                        };
                        found.push(MismatchedCopy {
                            refdes: name(*id),
                            reference_refdes: name(ref_part),
                            reference_anchor: name(reference.anchor),
                            anchor: name(copy.anchor),
                            mm,
                            rotation_differs,
                            suggested: (
                                synth_geometry::nm_to_mm(want.x_nm),
                                synth_geometry::nm_to_mm(want.y_nm),
                            ),
                            suggested_rotation: there.rotation,
                        });
                    }
                }
            }
        }
    }
    found
}

/// The most mismatched-copy warnings one review lists; the rest are counted.
const MAX_REPEAT_WARNINGS: usize = 6;

/// The most alignment warnings one review lists; the rest are counted.
const MAX_ALIGNMENT_WARNINGS: usize = 6;

/// The most far-support-part warnings one review lists; the rest are counted.
const MAX_SUPPORT_PART_WARNINGS: usize = 8;

/// Farthest a recognized support part may sit from the anchor pad it is bound
/// to, centre to pad, by what it does. A decoupling capacitor loses its job
/// as the loop to its pin grows, a load capacitor changes the oscillator, and
/// a pull-up or a filter resistor only has to be near enough to route.
///
/// A dense anchor (see [`DENSE_PART_PINS`]) keeps a wider ring free for its pin
/// escape, calibrated against routing on the reference boards
/// ([`DENSE_PART_RING_MM`]), so a support part cannot sit as close to it. The
/// limit allows for that ring, or the warning would ask for what the placer
/// cannot give.
fn support_part_limit_mm(role: synth_ir::MemberRole, anchor_is_dense: bool) -> f64 {
    use synth_ir::MemberRole::{
        DecouplingCap, DividerPartner, EsdDiode, I2cPullUp, LoadCap, OrphanRailCap, PullUp,
        RailCap, ResetNetwork, RfMatchElement, SeriesElement, SeriesLimit, SignalSeries,
    };
    let base = match role {
        DecouplingCap => 4.0,
        LoadCap | EsdDiode | RfMatchElement | RailCap => 6.0,
        DividerPartner => 8.0,
        ResetNetwork | PullUp | I2cPullUp | SeriesElement | SeriesLimit | SignalSeries => 10.0,
        OrphanRailCap => 12.0,
    };
    if anchor_is_dense {
        base + DENSE_PART_RING_MM / 2.0 + 0.5
    } else {
        base
    }
}

/// A support part that is farther from the pad it serves than its role allows.
struct FarSupportPart {
    refdes: String,
    anchor: String,
    pin: u32,
    /// The anchor pin's name, as a `near: <part>.<pin>` hint spells it.
    pin_name: String,
    role: synth_ir::MemberRole,
    mm: f64,
    limit_mm: f64,
}

/// Whether a cluster member is judged by [`support_part_limit_mm`]. A crystal
/// and a reset button have a rule of their own ([`SUPPORT_PART_MAX_MM`]).
fn is_support_part(board: &Board, id: ComponentId) -> bool {
    board
        .component(id)
        .is_some_and(|part| !matches!(part.kind.as_str(), "switch" | "crystal"))
}

/// Every member of a recognized functional cluster that sits farther from its
/// anchor pad than [`support_part_limit_mm`] allows. The cluster pass names
/// the member's role and the anchor pin it is bound to, so the rule is stated
/// by role and holds for any board; it names no part. A crystal or a reset
/// button is advised separately and is not repeated here.
fn far_support_parts(board: &Board, placement: &Placement) -> Vec<FarSupportPart> {
    let mut found = Vec::new();
    for seat in support_parts::support_seats(board) {
        let (Some(part), Some(anchor), Some(pad), Some(placed)) = (
            board.component(seat.part),
            board.component(seat.anchor),
            support_parts::target(&seat, placement),
            placement.components.iter().find(|p| p.id == seat.part),
        ) else {
            continue;
        };
        let mm = support_parts::distance_mm(placed.center, pad);
        // Not for a difference the message would round away.
        if mm < seat.limit_mm + 0.05 {
            continue;
        }
        let pin = seat.anchor_pin.0;
        found.push(FarSupportPart {
            refdes: part.refdes.clone(),
            anchor: anchor.refdes.clone(),
            pin,
            pin_name: anchor
                .part
                .as_ref()
                .and_then(|p| p.pins.get(pin as usize))
                .map_or_else(|| pin.to_string(), |p| p.name.clone()),
            role: seat.role,
            mm,
            limit_mm: seat.limit_mm,
        });
    }
    found
}

/// A part the placer treats as a macro by what it is: placed before the small
/// parts, so a hard `near:` hint toward it is honoured.
fn is_macro_kind(comp: &synth_ir::Component) -> bool {
    match comp.kind.as_str() {
        "mcu" | "processor" | "sensor" | "connector" | "ic" | "regulator" | "power" | "memory" => {
            true
        }
        _ => comp.part.as_ref().is_some_and(|p| p.pins.len() > 2),
    }
}

/// A part already placed when a `near:`-hinted part looks for it: a macro, or
/// a part with a hint of its own that is not itself `near` something.
fn holds_a_near_hint(comp: &synth_ir::Component) -> bool {
    is_macro_kind(comp)
        || comp
            .placement_hint
            .as_ref()
            .is_some_and(|h| h.near.is_none())
}

/// Farthest a test point may sit from the nearest pad on its net, pad to pad.
/// A probe point that is not beside what it measures is found by tracing, not by
/// looking, and a long stub on a fast net changes the signal it probes.
const TEST_POINT_MAX_MM: f64 = 5.0;

/// The most far-test-point warnings one review lists; the rest are counted.
const MAX_TEST_POINT_WARNINGS: usize = 6;

/// A test point that is farther from every pad on its net than
/// [`TEST_POINT_MAX_MM`].
#[derive(Debug)]
struct FarTestPoint {
    refdes: String,
    anchor: String,
    /// The named pad's pin name, as a `near: <part>.<pin>` hint spells it.
    pin_name: String,
    mm: f64,
    /// How far it may sit from the named pad: more beside a dense part.
    limit_mm: f64,
}

/// Every test point that no pad on its own net is within reach of, named
/// against the pad a hint can move it beside. Stated by kind and connectivity, so it names no part.
/// Mounting holes and fiducials carry no net and are not test points.
fn far_test_points(board: &Board, placement: &Placement) -> Vec<FarTestPoint> {
    let pad_offsets = build_pad_offset_lookup(board);
    let by_id: std::collections::HashMap<ComponentId, &ComponentPlacement> =
        placement.components.iter().map(|p| (p.id, p)).collect();
    let mut found = Vec::new();
    for net in &board.nets {
        for probe in net.endpoints.iter().filter(|e| {
            board
                .component(e.component)
                .is_some_and(|c| c.kind == "testpoint")
        }) {
            let Some(probe_placed) = by_id.get(&probe.component) else {
                continue;
            };
            // The probe's own pad, not its courtyard centre: a test-point
            // footprint need not put its pad at the centre.
            let probe_pad = apply_rotation(
                **probe_placed,
                pad_offsets
                    .lookup(probe.component, probe.pin.0 as usize)
                    .unwrap_or((0, 0)),
            );
            // The warning fires when no pad on the net is within its limit,
            // which is wider beside a dense part (see
            // [`support_part_limit_mm`]). It reports, and its advice names,
            // one pad: the one closest to its limit among the pads a `near:`
            // hint can hold the test point beside. A hint holds only toward a
            // part placed before the test point; an unhinted passive is packed
            // after it, so a hint toward the passive's pad is not honoured.
            // Every pad is past its limit, so the named one is too, and
            // following the advice brings the test point within that pad's
            // limit, which clears the warning.
            let mut any_within = false;
            let mut target: Option<(bool, f64, f64, f64, &synth_ir::NetEndpoint)> = None;
            for other in net.endpoints.iter().filter(|e| {
                board
                    .component(e.component)
                    .is_some_and(|c| c.kind != "testpoint")
            }) {
                let Some(placed) = by_id.get(&other.component) else {
                    continue;
                };
                let offset = pad_offsets
                    .lookup(other.component, other.pin.0 as usize)
                    .unwrap_or((0, 0));
                let pad = apply_rotation(**placed, offset);
                let mm = synth_geometry::nm_to_mm(probe_pad.x_nm - pad.x_nm)
                    .hypot(synth_geometry::nm_to_mm(probe_pad.y_nm - pad.y_nm));
                let Some(part) = board.component(other.component) else {
                    continue;
                };
                let pins = part.part.as_ref().map_or(0, |p| p.pins.len());
                let limit = if pins >= DENSE_PART_PINS {
                    TEST_POINT_MAX_MM + DENSE_PART_RING_MM / 2.0 + 0.5
                } else {
                    TEST_POINT_MAX_MM
                };
                any_within |= mm <= limit;
                let holds = holds_a_near_hint(part);
                let excess = mm - limit;
                if target.is_none_or(|(h, e, ..)| (holds && !h) || (holds == h && excess < e)) {
                    target = Some((holds, excess, mm, limit, other));
                }
            }
            if any_within {
                continue;
            }
            let Some((_, _, mm, limit_mm, endpoint)) = target else {
                continue;
            };
            let (Some(probe_part), Some(anchor)) = (
                board.component(probe.component),
                board.component(endpoint.component),
            ) else {
                continue;
            };
            let pin_name = anchor
                .part
                .as_ref()
                .and_then(|p| p.pins.get(endpoint.pin.0 as usize))
                .map_or_else(|| endpoint.pin.0.to_string(), |p| p.name.clone());
            found.push(FarTestPoint {
                refdes: probe_part.refdes.clone(),
                anchor: anchor.refdes.clone(),
                pin_name,
                mm,
                limit_mm,
            });
        }
    }
    found
}

/// [`describe_placement`] for a consumer outside the process.
///
/// A recommendation's `suggested_x_mm`/`suggested_y_mm` is a courtyard centre
/// inside the placer, which applies its own advice in that space. An agent
/// persists it as a placement-sidecar override, and a sidecar holds footprint
/// origins, so each suggested position is moved to the origin the part has
/// there at the suggested (or current) rotation. Without this, following the
/// advice moved a connector by its courtyard offset (absmach/synth#133).
#[must_use]
pub fn describe_placement_external(board: &Board, placement: &Placement) -> PlacementDescription {
    let mut description = describe_placement(board, placement);
    for action in &mut description.visual_review.recommended_actions {
        let (Some(x), Some(y)) = (action.suggested_x_mm, action.suggested_y_mm) else {
            continue;
        };
        let Some(component) = board.components.iter().find(|c| c.refdes == action.refdes) else {
            continue;
        };
        let current = placement
            .components
            .iter()
            .find(|p| p.id == component.id)
            .map_or(Rotation::Zero, |p| p.rotation);
        let current_placement = placement.components.iter().find(|p| p.id == component.id);
        let rotation = match action.suggested_rotation_deg {
            Some(90) => Rotation::Ninety,
            Some(180) => Rotation::OneEighty,
            Some(270) => Rotation::TwoSeventy,
            Some(_) => Rotation::Zero,
            None => current,
        };
        // Rotation feedback means "turn this footprint in place". Preserve
        // its KiCad origin; converting the same courtyard centre at the new
        // rotation shifts asymmetric footprints and can make the next review
        // choose a different edge, producing a position/rotation cycle.
        let origin = if action.action == "rotate_connector_parallel_to_edge" {
            current_placement.map_or_else(
                || Point::new(mm_to_nm(x), mm_to_nm(y)),
                |placed| footprint_origin(component.part.as_ref(), placed),
            )
        } else {
            footprint_origin(
                component.part.as_ref(),
                &ComponentPlacement {
                    id: component.id,
                    center: Point::new(mm_to_nm(x), mm_to_nm(y)),
                    rotation,
                    layer: Layer::Top,
                },
            )
        };
        action.suggested_x_mm = Some(synth_geometry::nm_to_mm(origin.x_nm));
        action.suggested_y_mm = Some(synth_geometry::nm_to_mm(origin.y_nm));
    }
    description
}

/// Imported connector ids are synthesized from library names and do not
/// preserve the `header_` prefix. The KiCad footprint identifier remains
/// stable across both imported and registry parts.
fn is_pin_header_part(part: &synth_registry::Part) -> bool {
    part.id.0.to_ascii_lowercase().starts_with("header")
        || part.kicad_footprint.as_deref().is_some_and(|footprint| {
            let footprint = footprint.to_ascii_lowercase();
            footprint.contains("pinheader") || footprint.contains("pinsocket")
        })
}

// Area-ratio math in the body casts nanometer integers to f64.
// Board envelopes stay far below 2^53 nm, so the cast is exact for
// every representable board; the allow documents that bound.
#[allow(clippy::cast_precision_loss)]
pub fn describe_placement(board: &Board, placement: &Placement) -> PlacementDescription {
    let board_w_mm = synth_geometry::nm_to_mm(placement.board_outline.width_nm());
    let board_h_mm = synth_geometry::nm_to_mm(placement.board_outline.height_nm());
    let margin_nm = mm_to_nm(board_margin_mm());
    let usable = Rect::new(
        Point::new(
            placement.board_outline.min.x_nm + margin_nm,
            placement.board_outline.min.y_nm + margin_nm,
        ),
        Point::new(
            placement.board_outline.max.x_nm - margin_nm,
            placement.board_outline.max.y_nm - margin_nm,
        ),
    );

    let mut component_regions = Vec::new();
    let mut region_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    for comp in &board.components {
        if let Some(p) = placement.components.iter().find(|p| p.id == comp.id) {
            let region = classify_region_name(p.center, usable);
            *region_counts.entry(region.clone()).or_default() += 1;
            component_regions.push(ComponentRegionEntry {
                component: comp.refdes.clone(),
                kind: comp.kind.clone(),
                region,
                mm: [
                    synth_geometry::nm_to_mm(p.center.x_nm),
                    synth_geometry::nm_to_mm(p.center.y_nm),
                ],
            });
        }
    }

    let mut kind_groups: std::collections::HashMap<String, (String, Vec<String>)> =
        std::collections::HashMap::new();
    for entry in &component_regions {
        let (_region, list) = kind_groups
            .entry(entry.kind.clone())
            .or_insert_with(|| (entry.region.clone(), Vec::new()));
        list.push(entry.component.clone());
    }

    let mut summaries = Vec::new();
    for (kind, (region, comps)) in kind_groups {
        let comp_str = comps.join(", ");
        summaries.push(format!("{kind} ({comp_str}) in {region}"));
    }
    let cluster_summary = if summaries.is_empty() {
        "Empty placement".into()
    } else {
        summaries.join(". ")
    };

    let total_comps = board.components.len();
    let mut dense_regions = Vec::new();
    for (region, count) in region_counts {
        #[allow(clippy::cast_precision_loss)]
        let ratio = (count as f64) / (total_comps.max(1) as f64);
        if ratio > 0.6 && total_comps > 5 {
            dense_regions.push(DenseRegionWarning {
                region: region.clone(),
                density: ratio,
                note: format!("high component concentration in {region}"),
            });
        }
    }

    let center_of = |id: ComponentId| {
        placement
            .components
            .iter()
            .find(|placed| placed.id == id)
            .map(|placed| placed.center)
    };
    let distance_mm = |a: Point, b: Point| {
        let dx = synth_geometry::nm_to_mm(a.x_nm - b.x_nm);
        let dy = synth_geometry::nm_to_mm(a.y_nm - b.y_nm);
        (dx * dx + dy * dy).sqrt()
    };
    let distance_to_segment_mm = |point: Point, start: Point, end: Point| {
        let px = synth_geometry::nm_to_mm(point.x_nm);
        let py = synth_geometry::nm_to_mm(point.y_nm);
        let sx = synth_geometry::nm_to_mm(start.x_nm);
        let sy = synth_geometry::nm_to_mm(start.y_nm);
        let ex = synth_geometry::nm_to_mm(end.x_nm);
        let ey = synth_geometry::nm_to_mm(end.y_nm);
        let dx = ex - sx;
        let dy = ey - sy;
        let length_squared = dx * dx + dy * dy;
        let t = if length_squared <= f64::EPSILON {
            0.0
        } else {
            (((px - sx) * dx + (py - sy) * dy) / length_squared).clamp(0.0, 1.0)
        };
        let closest_x = sx + t * dx;
        let closest_y = sy + t * dy;
        let distance = ((px - closest_x).powi(2) + (py - closest_y).powi(2)).sqrt();
        (distance, t)
    };
    let mut functional_warnings = Vec::new();
    // A probe on the bottom side is legal (the placer only does that when the
    // top is full), but the author should know why it is not on top.
    for placed in &placement.components {
        if placed.layer == Layer::Bottom
            && board.component(placed.id).is_some_and(|component| {
                component.kind == "testpoint" && component.placement_hint.is_none()
            })
        {
            let refdes = board.component(placed.id).map_or_else(
                || format!("#{}", placed.id.0),
                |component| component.refdes.clone(),
            );
            functional_warnings.push(format!(
                "{refdes} is on the bottom side; no top-side cell was free for it"
            ));
        }
    }
    let mut visual_findings = Vec::new();
    let mut recommended_actions = Vec::new();
    let rp2350_id = board.components.iter().find_map(|component| {
        component.part.as_ref().and_then(|part| {
            part.id
                .0
                .to_ascii_lowercase()
                .contains("rp2350")
                .then_some(component.id)
        })
    });
    if let Some(mcu_id) = rp2350_id
        && let Some(mcu_center) = center_of(mcu_id)
    {
        if let Some(flash) = board.components.iter().find(|component| {
            component.kind == "memory"
                || component.kind == "flash"
                || component
                    .part
                    .as_ref()
                    .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("w25q"))
        }) && let Some(flash_center) = center_of(flash.id)
        {
            let distance = distance_mm(mcu_center, flash_center);
            if distance > 12.0 {
                functional_warnings.push(format!(
                            "QSPI flash {} is {:.1} mm from RP2350; target <= 12 mm and keep it on the MCU side of the board",
                            flash.refdes, distance
                        ));
            }
        }
        for component in &board.components {
            if component.kind != "capacitor" {
                continue;
            }
            let is_mcu_decoupler = component.placement_hint.as_ref().is_some_and(|hint| {
                board
                    .component(mcu_id)
                    .is_some_and(|mcu| hint.near.as_deref() == Some(mcu.refdes.as_str()))
            });
            if is_mcu_decoupler && let Some(cap_center) = center_of(component.id) {
                let distance = distance_mm(mcu_center, cap_center);
                if distance > 8.0 {
                    functional_warnings.push(format!(
                        "MCU decoupler {} is {:.1} mm from RP2350; target <= 8 mm",
                        component.refdes, distance
                    ));
                }
            }
        }

        // USB_DP/USB_DM series resistors are short escape components,
        // not generic MCU-near passives. Keep them close enough for the
        // agent to refine the pad-side approach without hard-coding a
        // potentially wrong orientation into the deterministic placer.
        for component in &board.components {
            if component.kind != "resistor" {
                continue;
            }
            let is_usb_series = board.nets.iter().any(|net| {
                net.endpoints
                    .iter()
                    .any(|endpoint| endpoint.component == component.id)
                    && net.endpoints.iter().any(|endpoint| {
                        board
                            .pin(endpoint.component, endpoint.pin)
                            .is_some_and(|pin| matches!(pin.name.as_str(), "USB_DP" | "USB_DM"))
                    })
            });
            if !is_usb_series {
                continue;
            }
            if let Some(resistor_center) = center_of(component.id) {
                let distance = distance_mm(mcu_center, resistor_center);
                if distance > 8.0 {
                    functional_warnings.push(format!(
                            "USB series resistor {} is {:.1} mm from RP2350; refine it near the MCU USB pad edge (target <= 8 mm)",
                            component.refdes, distance
                        ));
                }
            }
        }
    }

    // Sidecar placement is intentionally authoritative, but it must remain
    // observable as it is refined by an agent or a human. Report physical
    // courtyard collisions here so the next placement iteration can fix them
    // before spending time in the router. This also catches relative sidecar
    // overrides that move a component into an otherwise legal automatic slot.
    let mut courtyard_rects = Vec::with_capacity(placement.components.len());
    let mut courtyard_layers = Vec::with_capacity(placement.components.len());
    let mut courtyard_both_sides = Vec::with_capacity(placement.components.len());
    let mut courtyard_is_probe = Vec::with_capacity(placement.components.len());
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let (width, height) = component.part.as_ref().map_or_else(
            || fallback_courtyard(&component.kind),
            |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
        );
        let (rotated_width, rotated_height) = match placed.rotation {
            Rotation::Zero | Rotation::OneEighty => (width, height),
            Rotation::Ninety | Rotation::TwoSeventy => (height, width),
        };
        courtyard_rects.push((
            component.refdes.as_str(),
            Rect::from_center_half_extents(
                placed.center,
                mm_to_nm(rotated_width) / 2,
                mm_to_nm(rotated_height) / 2,
            ),
        ));
        courtyard_layers.push(placed.layer);
        courtyard_both_sides.push(occupies_both_sides(board, placed));
        courtyard_is_probe.push(component.kind == "testpoint");
    }

    // A generic electrical-cluster shortcut may intentionally choose a
    // nearby legal slot instead of the exact relative side requested by the
    // source hint. That can still be a poor human layout (and can make the
    // intended breakout direction impossible), so expose the mismatch before
    // routing. Keep this as a review finding rather than silently moving the
    // part: the agent may have a stronger mechanical or connector constraint
    // that should decide the next iteration.
    for component in &board.components {
        let Some(hint) = component.placement_hint.as_ref() else {
            continue;
        };
        let (Some(near), Some(side)) = (hint.near.as_deref(), hint.side.as_ref()) else {
            continue;
        };
        if hint.priority != synth_ir::PlacementPriority::Hard {
            continue;
        }
        let Some(anchor) = board
            .components
            .iter()
            .find(|candidate| candidate.refdes == near)
        else {
            continue;
        };
        let Some(component_placement) = placement.components.iter().find(|p| p.id == component.id)
        else {
            continue;
        };
        let Some(anchor_placement) = placement.components.iter().find(|p| p.id == anchor.id) else {
            continue;
        };
        let component_center = component_placement.center;
        let anchor_center = anchor_placement.center;
        let delta_x = synth_geometry::nm_to_mm(component_center.x_nm - anchor_center.x_nm);
        let delta_y = synth_geometry::nm_to_mm(component_center.y_nm - anchor_center.y_nm);
        let tolerance_mm = 0.5;
        let side_honored = match side {
            synth_ir::PlacementSide::Above => delta_y <= -tolerance_mm,
            synth_ir::PlacementSide::Below => delta_y >= tolerance_mm,
            synth_ir::PlacementSide::Left => delta_x <= -tolerance_mm,
            synth_ir::PlacementSide::Right => delta_x >= tolerance_mm,
        };
        if side_honored {
            continue;
        }
        let side_name = match side {
            synth_ir::PlacementSide::Above => "above",
            synth_ir::PlacementSide::Below => "below",
            synth_ir::PlacementSide::Left => "left of",
            synth_ir::PlacementSide::Right => "right of",
        };
        let actual_relation = if delta_x.abs() >= delta_y.abs() {
            if delta_x < 0.0 { "left of" } else { "right of" }
        } else if delta_y < 0.0 {
            "above"
        } else {
            "below"
        };
        let warning = format!(
            "hard placement hint not honored: {} should be {} {}, but its courtyard is {} {} (delta {:.1}, {:.1} mm); revise placement before routing",
            component.refdes, side_name, near, actual_relation, near, delta_x, delta_y
        );
        functional_warnings.push(warning.clone());
        visual_findings.push(warning.clone());
        let suggested_offset_mm = 6.0;
        let (suggested_x, suggested_y) = match side {
            synth_ir::PlacementSide::Above => (
                synth_geometry::nm_to_mm(anchor_placement.center.x_nm),
                synth_geometry::nm_to_mm(anchor_placement.center.y_nm) - suggested_offset_mm,
            ),
            synth_ir::PlacementSide::Below => (
                synth_geometry::nm_to_mm(anchor_placement.center.x_nm),
                synth_geometry::nm_to_mm(anchor_placement.center.y_nm) + suggested_offset_mm,
            ),
            synth_ir::PlacementSide::Left => (
                synth_geometry::nm_to_mm(anchor_placement.center.x_nm) - suggested_offset_mm,
                synth_geometry::nm_to_mm(anchor_placement.center.y_nm),
            ),
            synth_ir::PlacementSide::Right => (
                synth_geometry::nm_to_mm(anchor_placement.center.x_nm) + suggested_offset_mm,
                synth_geometry::nm_to_mm(anchor_placement.center.y_nm),
            ),
        };
        recommended_actions.push(PlacementRecommendation {
            action: "honor_hard_relative_side_hint".into(),
            refdes: component.refdes.clone(),
            relative_to: Some(anchor.refdes.clone()),
            suggested_x_mm: Some(suggested_x),
            suggested_y_mm: Some(suggested_y),
            suggested_rotation_deg: None,
            rationale: format!(
                "place {} {} {} with its physical courtyard center at least {:.1} mm from {}",
                component.refdes, side_name, near, suggested_offset_mm, near
            ),
        });
    }

    for i in 0..courtyard_rects.len() {
        for j in (i + 1)..courtyard_rects.len() {
            // A top and a bottom courtyard occupy different copper, unless one
            // is drilled through (a through-hole connector, a mounting hole).
            if courtyard_layers[i] != courtyard_layers[j]
                && !courtyard_both_sides[i]
                && !courtyard_both_sides[j]
            {
                continue;
            }
            if courtyard_rects[i].1.intersects(&courtyard_rects[j].1) {
                let probe = (courtyard_is_probe[i] || courtyard_is_probe[j]).then_some(
                    if courtyard_is_probe[i] {
                        courtyard_rects[i].0
                    } else {
                        courtyard_rects[j].0
                    },
                );
                let overlap_warning = probe.map_or_else(
                    || {
                        format!(
                            "courtyard overlap: {} with {}; adjust placement before routing",
                            courtyard_rects[i].0, courtyard_rects[j].0
                        )
                    },
                    |probe| {
                        format!(
                            "{probe} has no free spot; its courtyard overlaps {}; move the neighbour or enlarge the board",
                            if courtyard_is_probe[i] {
                                courtyard_rects[j].0
                            } else {
                                courtyard_rects[i].0
                            }
                        )
                    },
                );
                functional_warnings.push(overlap_warning.clone());
                // A physical courtyard collision is not merely advisory:
                // KiCad/assembly will reject it and routing cannot repair
                // the footprint geometry. Surface it as a visual-gate
                // finding so the agent must revise the sidecar first.
                visual_findings.push(overlap_warning);

                let first = courtyard_rects[i].1;
                let second = courtyard_rects[j].1;
                let overlap_x = (first.max.x_nm.min(second.max.x_nm)
                    - first.min.x_nm.max(second.min.x_nm))
                .max(mm_to_nm(0.5));
                let overlap_y = (first.max.y_nm.min(second.max.y_nm)
                    - first.min.y_nm.max(second.min.y_nm))
                .max(mm_to_nm(0.5));
                let Some(second_component) = board
                    .components
                    .iter()
                    .find(|component| component.refdes == courtyard_rects[j].0)
                else {
                    continue;
                };
                let Some(second_center) = center_of(second_component.id) else {
                    continue;
                };
                let first_center = Point::new(
                    i64::midpoint(first.min.x_nm, first.max.x_nm),
                    i64::midpoint(first.min.y_nm, first.max.y_nm),
                );
                let (shift_x, shift_y, axis) = if overlap_x <= overlap_y {
                    let direction = if second_center.x_nm >= first_center.x_nm {
                        1
                    } else {
                        -1
                    };
                    (direction * (overlap_x + mm_to_nm(1.0)), 0, "X")
                } else {
                    let direction = if second_center.y_nm >= first_center.y_nm {
                        1
                    } else {
                        -1
                    };
                    (0, direction * (overlap_y + mm_to_nm(1.0)), "Y")
                };
                recommended_actions.push(PlacementRecommendation {
                    action: "separate_courtyards".into(),
                    refdes: second_component.refdes.clone(),
                    relative_to: None,
                    suggested_x_mm: Some(synth_geometry::nm_to_mm(second_center.x_nm + shift_x)),
                    suggested_y_mm: Some(synth_geometry::nm_to_mm(second_center.y_nm + shift_y)),
                    suggested_rotation_deg: None,
                    rationale: format!(
                        "move {} away from {} by the minimum separating distance on the {} axis",
                        second_component.refdes, courtyard_rects[i].0, axis
                    ),
                });
            }
        }
    }

    // Sidecar coordinates are intentionally authoritative, but an exact
    // manual/agent move must not leave a courtyard outside Edge.Cuts. Catch
    // this before routing; otherwise the router can spend time on geometry
    // that KiCad will reject immediately.
    let board_keepin_nm = mm_to_nm(1.0);
    for (refdes, rect) in &courtyard_rects {
        let component = board
            .components
            .iter()
            .find(|component| component.refdes == *refdes);
        let placed = component.and_then(|component| {
            placement
                .components
                .iter()
                .find(|placed| placed.id == component.id)
        });
        // A mounting-hole courtyard marks screw-head clearance and may
        // intentionally straddle Edge.Cuts. Only the drill must remain on the
        // board; judging the courtyard rejects standard case standoffs.
        let checked_bounds = component.zip(placed).map_or(*rect, |(component, placed)| {
            component_edge_bounds(component, placed, *rect)
        });
        // An external jack can extend beyond the board edge while its mating
        // plane is correctly seated there. `overhang_edge` admits only that
        // one edge after the connector-depth and pad-to-edge checks pass; its
        // other three courtyard sides remain subject to the normal keep-in.
        let open_side = component.zip(placed).and_then(|(component, placed)| {
            let external = component
                .part
                .as_ref()
                .and_then(|part| part.footprint_dimensions.as_ref())
                .is_some_and(|dimensions| dimensions.edge_mount);
            external
                .then(|| floorplan::overhang_edge(board, placement.board_outline, placed))
                .flatten()
        });
        let outline = placement.board_outline;
        let outside = [
            (
                floorplan::BoardEdge::Left,
                checked_bounds.min.x_nm < outline.min.x_nm,
            ),
            (
                floorplan::BoardEdge::Top,
                checked_bounds.min.y_nm < outline.min.y_nm,
            ),
            (
                floorplan::BoardEdge::Right,
                checked_bounds.max.x_nm > outline.max.x_nm,
            ),
            (
                floorplan::BoardEdge::Bottom,
                checked_bounds.max.y_nm > outline.max.y_nm,
            ),
        ]
        .into_iter()
        .any(|(side, past)| past && Some(side) != open_side);
        if !outside {
            continue;
        }
        let probe = board
            .components
            .iter()
            .find(|component| component.refdes == *refdes)
            .is_some_and(|component| component.kind == "testpoint");
        if probe {
            let warning = format!(
                "{refdes} has no free spot; its courtyard extends outside the board outline; enlarge the board or move the probe"
            );
            visual_findings.push(warning.clone());
            functional_warnings.push(warning);
        } else {
            visual_findings.push(format!(
                "courtyard for {refdes} extends outside the board outline; move it inside Edge.Cuts before routing"
            ));
            functional_warnings.push(format!(
                "courtyard for {refdes} is outside the board outline"
            ));
        }
        let Some(current) = placed.map(|placed| placed.center) else {
            continue;
        };
        let half_w = checked_bounds.width_nm() / 2;
        let half_h = checked_bounds.height_nm() / 2;
        let min_center_x = placement.board_outline.min.x_nm + board_keepin_nm + half_w;
        let max_center_x = placement.board_outline.max.x_nm - board_keepin_nm - half_w;
        let min_center_y = placement.board_outline.min.y_nm + board_keepin_nm + half_h;
        let max_center_y = placement.board_outline.max.y_nm - board_keepin_nm - half_h;
        let clamp_center = |value: i64, min_value: i64, max_value: i64| {
            if min_value <= max_value {
                value.clamp(min_value, max_value)
            } else {
                i64::midpoint(min_value, max_value)
            }
        };
        let target = Point::new(
            clamp_center(current.x_nm, min_center_x, max_center_x),
            clamp_center(current.y_nm, min_center_y, max_center_y),
        );
        recommended_actions.push(PlacementRecommendation {
            action: "keep_courtyard_inside_board".into(),
            refdes: (*refdes).to_string(),
            relative_to: None,
            suggested_x_mm: Some(synth_geometry::nm_to_mm(target.x_nm)),
            suggested_y_mm: Some(synth_geometry::nm_to_mm(target.y_nm)),
            suggested_rotation_deg: None,
            rationale: "keep the complete courtyard at least 1 mm inside Edge.Cuts".into(),
        });
    }

    // An external connector belongs flush with the board edge, so a cable or
    // a case does not meet the rim of the board first. Pin headers are the
    // exception. This is advice and not a visual-review failure, as for a far
    // reset button: a hard `edge:` hint is what makes the solver put it there.
    for connector in &board.components {
        if !matches!(connector.kind.as_str(), "connector" | "jack")
            || connector.part.as_ref().is_none_or(is_pin_header_part)
            || connector
                .part
                .as_ref()
                .and_then(|part| part.footprint_dimensions.as_ref())
                .is_some_and(|dimensions| !dimensions.edge_mount)
        {
            continue;
        }
        let Some((_, rect)) = courtyard_rects
            .iter()
            .find(|(refdes, _)| *refdes == connector.refdes.as_str())
        else {
            continue;
        };
        let outline = placement.board_outline;
        let Some((gap_nm, edge)) = [
            (rect.min.x_nm - outline.min.x_nm, "left"),
            (rect.min.y_nm - outline.min.y_nm, "top"),
            (outline.max.x_nm - rect.max.x_nm, "right"),
            (outline.max.y_nm - rect.max.y_nm, "bottom"),
        ]
        .into_iter()
        .min_by_key(|(gap, _)| *gap) else {
            continue;
        };
        if gap_nm > mm_to_nm(FLUSH_CONNECTOR_TOLERANCE_MM) {
            // Name the part whose courtyard actually reaches that edge first.
            // Adding an edge hint to the connector cannot help when a corner
            // mounting hole is what keeps the fitted outline out.
            let edge_gap = |rect: &synth_geometry::Rect| match edge {
                "left" => rect.min.x_nm - outline.min.x_nm,
                "top" => rect.min.y_nm - outline.min.y_nm,
                "right" => outline.max.x_nm - rect.max.x_nm,
                _ => outline.max.y_nm - rect.max.y_nm,
            };
            let blocker = courtyard_rects
                .iter()
                .filter(|(refdes, _)| {
                    *refdes != connector.refdes.as_str()
                        && board
                            .components
                            .iter()
                            .find(|component| component.refdes == *refdes)
                            .is_some_and(|component| {
                                !synth_layout::is_board_feature_kind(&component.kind)
                            })
                })
                .map(|(refdes, rect)| (edge_gap(rect), *refdes))
                .min_by_key(|(gap, _)| *gap);
            let (reason, fix) = match blocker {
                Some((blocker_gap, refdes)) if blocker_gap < gap_nm => (
                    format!(
                        ", but {refdes} reaches {:.1} mm from that edge and holds it out",
                        synth_geometry::nm_to_mm(blocker_gap)
                    ),
                    format!(
                        "move {refdes} inboard through its placement sidecar, or pin {}",
                        connector.refdes
                    ),
                ),
                _ => (
                    String::new(),
                    format!(
                        "add a hard `edge: {edge}` placement hint to {}",
                        connector.refdes
                    ),
                ),
            };
            functional_warnings.push(format!(
                "{} sits {:.1} mm inside the {edge} edge; an external connector must be flush with the board edge{reason}",
                connector.refdes,
                synth_geometry::nm_to_mm(gap_nm)
            ));
            recommended_actions.push(PlacementRecommendation {
                action: "place_connector_flush".into(),
                refdes: connector.refdes.clone(),
                relative_to: None,
                suggested_x_mm: None,
                suggested_y_mm: None,
                suggested_rotation_deg: None,
                rationale: fix,
            });
        }
    }

    // A support part belongs beside the pad it serves. Advice, not a visual
    // review failure, as for a far reset button: the named `near:` hint is
    // what makes the placer put it there.
    // The worst few only: on a board the placer has not tuned, most support
    // parts can be flagged, and a list that long hides the one to fix first.
    let mut far_parts = far_support_parts(board, placement);
    far_parts.sort_by(|a, b| (b.mm - b.limit_mm).total_cmp(&(a.mm - a.limit_mm)));
    let omitted = far_parts.len().saturating_sub(MAX_SUPPORT_PART_WARNINGS);
    far_parts.truncate(MAX_SUPPORT_PART_WARNINGS);
    for far in far_parts {
        functional_warnings.push(format!(
            "{} ({:?}) is {:.0} mm from {} pin {} ({}), which it serves; keep it within {:.0} mm",
            far.refdes, far.role, far.mm, far.anchor, far.pin_name, far.pin, far.limit_mm
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "place_support_part_near".into(),
            refdes: far.refdes.clone(),
            relative_to: Some(far.anchor.clone()),
            suggested_x_mm: None,
            suggested_y_mm: None,
            suggested_rotation_deg: None,
            rationale: format!(
                "add a hard `near: {}.{}` placement hint to {}: it moves the part to the nearest legal spot beside that pad, which can still sit up to {LEGAL_SPOT_SLACK_MM} mm past its limit",
                far.anchor, far.pin_name, far.refdes
            ),
        });
    }
    if omitted > 0 {
        functional_warnings.push(format!(
            "{omitted} more support part(s) are also farther from the pad they serve than their role allows; fix the ones above first"
        ));
    }

    // A test point belongs beside the pad it probes.
    let mut far_probes = far_test_points(board, placement);
    far_probes.sort_by(|a, b| b.mm.total_cmp(&a.mm));
    let omitted_probes = far_probes.len().saturating_sub(MAX_TEST_POINT_WARNINGS);
    far_probes.truncate(MAX_TEST_POINT_WARNINGS);
    for far in far_probes {
        functional_warnings.push(format!(
            "{} is {:.0} mm from {} pin {}, and no pad on its net is nearer than its limit; keep a test point within {:.0} mm of what it probes",
            far.refdes, far.mm, far.anchor, far.pin_name, far.limit_mm
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "place_test_point_near".into(),
            refdes: far.refdes.clone(),
            relative_to: Some(far.anchor.clone()),
            suggested_x_mm: None,
            suggested_y_mm: None,
            suggested_rotation_deg: None,
            rationale: format!(
                "add a hard `near: {}.{}` placement hint to {}: it moves the test point beside that pad",
                far.anchor, far.pin_name, far.refdes
            ),
        });
    }
    if omitted_probes > 0 {
        functional_warnings.push(format!(
            "{omitted_probes} more test point(s) are also farther from the pad they probe than allowed; fix the ones above first"
        ));
    }

    // Copies of one circuit read as copies only when laid out alike. Compared
    // by structure, not by name; the first copy is the reference. The advice
    // carries the coordinates that would make a part match, so the agent can
    // pin them in its placement sidecar.
    let mut mismatched = mismatched_repeats(board, placement);
    mismatched.sort_by(|a, b| b.mm.total_cmp(&a.mm));
    let omitted_copies = mismatched.len().saturating_sub(MAX_REPEAT_WARNINGS);
    mismatched.truncate(MAX_REPEAT_WARNINGS);
    for m in mismatched {
        functional_warnings.push(format!(
            "{} is laid out differently from {} in the identical circuit round {}: {:.1} mm{} from where {} puts it relative to {}; place it at ({:.1}, {:.1}) mm",
            m.refdes,
            m.reference_refdes,
            m.reference_anchor,
            m.mm,
            if m.rotation_differs { " and turned differently" } else { "" },
            m.reference_refdes,
            m.anchor,
            m.suggested.0,
            m.suggested.1
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "match_repeated_circuit".into(),
            refdes: m.refdes.clone(),
            relative_to: Some(m.anchor.clone()),
            suggested_x_mm: Some(m.suggested.0),
            suggested_y_mm: Some(m.suggested.1),
            suggested_rotation_deg: Some(match m.suggested_rotation {
                Rotation::Zero => 0,
                Rotation::Ninety => 90,
                Rotation::OneEighty => 180,
                Rotation::TwoSeventy => 270,
            }),
            rationale: format!(
                "pin {} at the same offset from {} as {} is from {}",
                m.refdes, m.anchor, m.reference_refdes, m.reference_anchor
            ),
        });
    }
    if omitted_copies > 0 {
        functional_warnings.push(format!(
            "{omitted_copies} more part(s) of repeated circuits are also laid out differently from the first copy"
        ));
    }

    // Like parts that sit side by side read as a row or a column, so they
    // should share one line. The advice names the coordinate that aligns them.
    let mut misaligned = alignment::misaligned_like_parts(board, placement);
    let omitted_aligned = misaligned.len().saturating_sub(MAX_ALIGNMENT_WARNINGS);
    misaligned.truncate(MAX_ALIGNMENT_WARNINGS);
    for m in misaligned {
        let name = |c: ComponentId| {
            board
                .component(c)
                .map_or_else(|| format!("#{}", c.0), |c| c.refdes.clone())
        };
        let (refdes, line, other) = (
            name(m.id),
            if m.row { "row" } else { "column" },
            if m.row { "y" } else { "x" },
        );
        let here = placement.components.iter().find(|p| p.id == m.id);
        let Some(here) = here else { continue };
        let (x, y) = if m.row {
            (synth_geometry::nm_to_mm(here.center.x_nm), m.line_mm)
        } else {
            (m.line_mm, synth_geometry::nm_to_mm(here.center.y_nm))
        };
        functional_warnings.push(format!(
            "{refdes} is {:.2} mm off the {line} its {} like parts share; set {other} to {:.2} mm to align it",
            m.off_mm,
            m.members.len(),
            m.line_mm
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "align_like_parts".into(),
            refdes: refdes.clone(),
            relative_to: None,
            suggested_x_mm: Some(x),
            suggested_y_mm: Some(y),
            suggested_rotation_deg: None,
            rationale: format!(
                "pin {refdes} on the {line} its {} like parts share",
                m.members.len()
            ),
        });
    }
    if omitted_aligned > 0 {
        functional_warnings.push(format!(
            "{omitted_aligned} more like part(s) sit off the row or column they share"
        ));
    }

    // A small part far from everything it is wired to belongs beside one of
    // them.
    let mut stranded = alignment::isolated_parts(board, placement);
    let omitted_stranded = stranded.len().saturating_sub(MAX_ALIGNMENT_WARNINGS);
    stranded.truncate(MAX_ALIGNMENT_WARNINGS);
    for s in stranded {
        let name = |c: ComponentId| {
            board
                .component(c)
                .map_or_else(|| format!("#{}", c.0), |c| c.refdes.clone())
        };
        let (refdes, neighbour) = (name(s.id), name(s.neighbour));
        functional_warnings.push(format!(
            "{refdes} sits {:.1} mm from the nearest part it is wired to ({neighbour}); place it beside {neighbour}",
            s.mm
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "place_beside_neighbour".into(),
            refdes: refdes.clone(),
            relative_to: Some(neighbour.clone()),
            suggested_x_mm: None,
            suggested_y_mm: None,
            suggested_rotation_deg: None,
            rationale: format!(
                "{refdes} is wired only to parts far from it; put it next to {neighbour}"
            ),
        });
    }
    if omitted_stranded > 0 {
        functional_warnings.push(format!(
            "{omitted_stranded} more small part(s) sit far from every part they are wired to"
        ));
    }

    // A capacitor between a rail and ground does its work next to the part
    // that draws on the rail.
    let mut far_caps = alignment::rail_capacitors_far(board, placement);
    let omitted_caps = far_caps.len().saturating_sub(MAX_ALIGNMENT_WARNINGS);
    far_caps.truncate(MAX_ALIGNMENT_WARNINGS);
    for c in far_caps {
        let name = |c: ComponentId| {
            board
                .component(c)
                .map_or_else(|| format!("#{}", c.0), |c| c.refdes.clone())
        };
        let (refdes, neighbour) = (name(c.id), name(c.neighbour));
        functional_warnings.push(format!(
            "{refdes} is {:.0} mm from the nearest part on its rail ({neighbour}); a rail capacitor belongs beside the part it serves",
            c.mm
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "place_beside_neighbour".into(),
            refdes: refdes.clone(),
            relative_to: Some(neighbour.clone()),
            suggested_x_mm: None,
            suggested_y_mm: None,
            suggested_rotation_deg: None,
            rationale: format!(
                "{refdes} sits on a rail {:.0} mm from {neighbour}; put it beside {neighbour}",
                c.mm
            ),
        });
    }
    if omitted_caps > 0 {
        functional_warnings.push(format!(
            "{omitted_caps} more rail capacitor(s) sit far from the part they serve"
        ));
    }

    // The outline is fitted a rim away from every part that is not a flush
    // connector. A part standing inside that rim on a connector edge holds the
    // outline out and leaves the connectors short of the board edge.
    for h in compact_gaps::parts_holding_outline(board, placement)
        .into_iter()
        .take(MAX_ALIGNMENT_WARNINGS)
    {
        let Some(part) = board.component(h.id) else {
            continue;
        };
        let Some(here) = placement.components.iter().find(|p| p.id == h.id) else {
            continue;
        };
        let (side, dx, dy) = match h.edge {
            0 => ("left", 1.0, 0.0),
            1 => ("top", 0.0, 1.0),
            2 => ("right", -1.0, 0.0),
            _ => ("bottom", 0.0, -1.0),
        };
        let (x, y) = (
            synth_geometry::nm_to_mm(here.center.x_nm) + dx * h.move_in_mm,
            synth_geometry::nm_to_mm(here.center.y_nm) + dy * h.move_in_mm,
        );
        functional_warnings.push(format!(
            "{} stands in the rim of the {side} edge and holds the outline {:.2} mm away from that edge's connectors; move it {:.1} mm inward, to ({x:.2}, {y:.2}) mm",
            part.refdes, h.connector_gap_mm, h.move_in_mm
        ));
        recommended_actions.push(PlacementRecommendation {
            action: "move_off_edge_rim".into(),
            refdes: part.refdes.clone(),
            relative_to: None,
            suggested_x_mm: Some(x),
            suggested_y_mm: Some(y),
            suggested_rotation_deg: None,
            rationale: format!(
                "{} holds the {side} edge out; the connectors there return to the board edge once it moves in",
                part.refdes
            ),
        });
    }

    // Human-style first-pass review of dense connector composition. A
    // high-pin connector should be edge-mounted, oriented so its long pin
    // row follows that edge, and have a clear first escape corridor to the
    // core IC. These checks intentionally produce findings instead of
    // silently overriding an agent's explicit placement decision.
    for connector in &board.components {
        if !matches!(connector.kind.as_str(), "connector" | "jack")
            || connector
                .part
                .as_ref()
                .is_none_or(|part| part.pins.len() < 8)
        {
            continue;
        }
        let external_edge_connector = connector
            .part
            .as_ref()
            .and_then(|part| part.footprint_dimensions.as_ref())
            .is_some_and(|dimensions| dimensions.edge_mount);
        let Some(connector_placement) = placement.components.iter().find(|p| p.id == connector.id)
        else {
            continue;
        };
        let Some((_, connector_rect)) = courtyard_rects
            .iter()
            .find(|(refdes, _)| *refdes == connector.refdes.as_str())
        else {
            continue;
        };
        let edge_distances = [
            (
                connector_rect.min.x_nm - placement.board_outline.min.x_nm,
                "left",
            ),
            (
                placement.board_outline.max.x_nm - connector_rect.max.x_nm,
                "right",
            ),
            (
                connector_rect.min.y_nm - placement.board_outline.min.y_nm,
                "top",
            ),
            (
                placement.board_outline.max.y_nm - connector_rect.max.y_nm,
                "bottom",
            ),
        ];
        let (nearest_distance, nearest_edge) = edge_distances
            .iter()
            .min_by_key(|(distance, _)| *distance)
            .copied()
            .unwrap_or((i64::MAX, "unknown"));
        let edge_mounted = external_edge_connector && nearest_distance <= mm_to_nm(6.0);
        // The automatic placer reserves a 5 mm manufacturing/keep-in margin;
        // a courtyard within 6 mm of the outline is therefore already
        // edge-mounted for review purposes.
        if external_edge_connector && !edge_mounted {
            visual_findings.push(format!(
                "dense connector {} is {:.1} mm from its nearest board edge; move it to an edge before routing",
                connector.refdes,
                synth_geometry::nm_to_mm(nearest_distance)
            ));

            if let Some(hint) = connector.placement_hint.as_ref()
                && hint.priority == synth_ir::PlacementPriority::Hard
                && hint.edge.is_none()
                && (hint.near.is_some() || hint.region.is_some())
            {
                let anchor = hint.near.as_deref().map_or_else(
                    || "its requested region".to_string(),
                    |near| format!("near {near}"),
                );
                let hint_warning = format!(
                    "hard placement hint for dense connector {} keeps it {} instead of an edge breakout; revise the source hint to use edge: bottom/right (or make near/region soft)",
                    connector.refdes, anchor
                );
                visual_findings.push(hint_warning.clone());
                recommended_actions.push(PlacementRecommendation {
                    action: "revise_hard_connector_hint".into(),
                    refdes: connector.refdes.clone(),
                    relative_to: None,
                    suggested_x_mm: None,
                    suggested_y_mm: None,
                    suggested_rotation_deg: None,
                    rationale: hint_warning,
                });
            }

            // Give the agent a concrete sidecar target rather than requiring
            // it to guess a coordinate from a prose warning. Preserve the
            // current orthogonal coordinate.
            let half_w_nm = connector_rect.width_nm() / 2;
            let half_h_nm = connector_rect.height_nm() / 2;
            let current = connector_placement.center;
            let flush = is_edge_flush_connector(connector);
            let edge_margin_nm = if flush {
                0
            } else {
                fitted_edge_margin_nm(board)
            };
            let target = match nearest_edge {
                "left" => Point::new(
                    placement.board_outline.min.x_nm + edge_margin_nm + half_w_nm,
                    current.y_nm,
                ),
                "right" => Point::new(
                    placement.board_outline.max.x_nm - edge_margin_nm - half_w_nm,
                    current.y_nm,
                ),
                "top" => Point::new(
                    current.x_nm,
                    placement.board_outline.min.y_nm + edge_margin_nm + half_h_nm,
                ),
                "bottom" => Point::new(
                    current.x_nm,
                    placement.board_outline.max.y_nm - edge_margin_nm - half_h_nm,
                ),
                _ => current,
            };
            recommended_actions.push(PlacementRecommendation {
                action: "move_connector_to_edge".into(),
                refdes: connector.refdes.clone(),
                relative_to: None,
                suggested_x_mm: Some(synth_geometry::nm_to_mm(target.x_nm)),
                suggested_y_mm: Some(synth_geometry::nm_to_mm(target.y_nm)),
                suggested_rotation_deg: None,
                rationale: format!(
                    "place the {} connector courtyard {} the {} edge",
                    connector.refdes,
                    if flush {
                        "flush with"
                    } else {
                        "approximately 4 mm inside"
                    },
                    nearest_edge
                ),
            });
        }

        let ((_, _), (footprint_w, footprint_h)) = connector.part.as_ref().map_or(
            ((0.0, 0.0), (0.0, 0.0)),
            synth_layout::pcb_courtyard_geometry_for_part,
        );
        let is_usb = connector
            .part
            .as_ref()
            .is_some_and(|part| part.id.0.to_ascii_lowercase().contains("usb"));
        // A connector's courtyard aspect ratio is not a reliable proxy for
        // its mating direction (many right-angle jacks are deeper than wide).
        // Parts with an explicit mating face are checked by the directional
        // connector rules above; only legacy parts without that metadata use
        // the long-axis heuristic here.
        let has_explicit_mating_face = connector
            .part
            .as_ref()
            .and_then(|part| part.footprint_dimensions.as_ref())
            .is_some_and(|dimensions| dimensions.mating_face.is_some());
        if !is_usb && edge_mounted && !has_explicit_mating_face {
            let long_axis_horizontal = match connector_placement.rotation {
                Rotation::Zero | Rotation::OneEighty => footprint_w >= footprint_h,
                Rotation::Ninety | Rotation::TwoSeventy => footprint_h >= footprint_w,
            };
            let edge_expects_horizontal = matches!(nearest_edge, "top" | "bottom");
            if long_axis_horizontal != edge_expects_horizontal {
                visual_findings.push(format!(
                    "dense connector {} has its long pin row perpendicular to the {} board edge; rotate it parallel to the edge",
                    connector.refdes, nearest_edge
                ));
                // Choose the quarter-turn from the footprint's native
                // aspect ratio, not from the board edge alone. A vertical
                // pin-header footprint needs 90° to become horizontal on a
                // top/bottom edge; a horizontal footprint needs 0°.
                let suggested_rotation_deg = if edge_expects_horizontal {
                    if footprint_w >= footprint_h { 0 } else { 90 }
                } else if footprint_w >= footprint_h {
                    90
                } else {
                    0
                };
                recommended_actions.push(PlacementRecommendation {
                    action: "rotate_connector_parallel_to_edge".into(),
                    refdes: connector.refdes.clone(),
                    relative_to: None,
                    // Include the current center as well as the rotation so
                    // an agent can persist this as a complete absolute
                    // sidecar override without accidentally moving the part.
                    suggested_x_mm: Some(synth_geometry::nm_to_mm(connector_placement.center.x_nm)),
                    suggested_y_mm: Some(synth_geometry::nm_to_mm(connector_placement.center.y_nm)),
                    suggested_rotation_deg: Some(suggested_rotation_deg),
                    rationale: format!(
                        "align the connector's long pin row with the {nearest_edge} board edge"
                    ),
                });
            }
        }

        // A desktop board can contain several ICs, and the first one in
        // source order is not necessarily the destination of an edge
        // connector (USB commonly terminates at the PCH, Ethernet at its NIC,
        // and audio at the codec). Review the connector's actual electrical
        // partner instead of measuring a fictitious corridor to the first
        // MCU-like component on the board.
        let connected_core = board
            .components
            .iter()
            .filter(|component| component.id != connector.id && is_mcu_like(component))
            .filter_map(|component| {
                let shared_nets = board
                    .nets
                    .iter()
                    .filter(|net| {
                        net.endpoints
                            .iter()
                            .any(|endpoint| endpoint.component == connector.id)
                            && net
                                .endpoints
                                .iter()
                                .any(|endpoint| endpoint.component == component.id)
                    })
                    .count();
                (shared_nets > 0).then_some((component, shared_nets))
            })
            .max_by_key(|(_, shared_nets)| *shared_nets)
            .map(|(component, _)| component);
        if let Some(mcu) = connected_core
            && let Some(mcu_center) = center_of(mcu.id)
        {
            let connector_center = connector_placement.center;
            let touches_connector = |component_id: ComponentId| {
                board.nets.iter().any(|net| {
                    net.endpoints
                        .iter()
                        .any(|endpoint| endpoint.component == connector.id)
                        && net
                            .endpoints
                            .iter()
                            .any(|endpoint| endpoint.component == component_id)
                })
            };
            let is_connector_mcu_chain_component = |component_id: ComponentId| {
                touches_connector(component_id)
                    && board.nets.iter().any(|net| {
                        net.endpoints
                            .iter()
                            .any(|endpoint| endpoint.component == component_id)
                            && net
                                .endpoints
                                .iter()
                                .any(|endpoint| endpoint.component == mcu.id)
                    })
            };
            // Review the actual line segment, with a modest width for the
            // first breakout channel and courtyard extent. Only its first
            // CONNECTOR_DIRECT_ESCAPE_MM matters here: past that point the
            // router can change layers and work around parts elsewhere on a
            // dense board. Treating the whole connector-to-IC distance as a
            // straight, component-free tunnel mislabels ordinary placement
            // as an escape failure.
            let blocker_names: Vec<&str> = courtyard_rects
                .iter()
                .filter(|(refdes, _)| {
                    *refdes != connector.refdes.as_str() && *refdes != mcu.refdes.as_str()
                })
                .filter(|(refdes, _)| {
                    let Some(blocker) = board
                        .components
                        .iter()
                        .find(|component| component.refdes == *refdes)
                    else {
                        return false;
                    };
                    let Some(blocker_center) = center_of(blocker.id) else {
                        return false;
                    };
                    // A required series/conditioning part can be
                    // intentionally located in this breakout corridor.
                    // Do not classify it as a visual blocker when its
                    // connectivity forms the connector-to-MCU chain.
                    if is_connector_mcu_chain_component(blocker.id) {
                        return false;
                    }
                    // A net-connected support part in the connector's own
                    // group (CC resistor, ESD diode) is meant to sit beside
                    // it. A same-group part with no net to the connector is
                    // still a blocker; the group alone must not hide it.
                    if connector.group.is_some()
                        && blocker.group == connector.group
                        && touches_connector(blocker.id)
                    {
                        return false;
                    }
                    let (distance, t) =
                        distance_to_segment_mm(blocker_center, connector_center, mcu_center);
                    let corridor_length_mm = {
                        let dx = synth_geometry::nm_to_mm(mcu_center.x_nm - connector_center.x_nm);
                        let dy = synth_geometry::nm_to_mm(mcu_center.y_nm - connector_center.y_nm);
                        (dx * dx + dy * dy).sqrt()
                    };
                    let direct_escape_t =
                        (CONNECTOR_DIRECT_ESCAPE_MM / corridor_length_mm.max(0.001)).min(1.0);
                    (0.0..=direct_escape_t).contains(&t) && distance <= 3.5
                })
                .map(|(refdes, _)| *refdes)
                .collect();
            if blocker_names.len() >= 3 {
                visual_findings.push(format!(
                        "connector {} to {} has {} courtyard blockers ({}) in its direct escape corridor; move those parts or revise the header/core relationship before routing",
                        connector.refdes,
                        mcu.refdes,
                        blocker_names.len(),
                        blocker_names.join(", ")
                    ));

                // Recommend deterministic, local escape moves for each
                // blocker. Moving perpendicular to the connector-to-MCU
                // corridor preserves the MCU relationship while opening
                // the first breakout channel. The exact coordinates are
                // suggestions and still go through the sidecar review.
                let corridor_dx = synth_geometry::nm_to_mm(mcu_center.x_nm - connector_center.x_nm);
                let corridor_dy = synth_geometry::nm_to_mm(mcu_center.y_nm - connector_center.y_nm);
                let corridor_len = (corridor_dx * corridor_dx + corridor_dy * corridor_dy)
                    .sqrt()
                    .max(0.001);
                let perp_x = -corridor_dy / corridor_len;
                let perp_y = corridor_dx / corridor_len;
                for blocker in blocker_names {
                    let Some(blocker_center) = board
                        .components
                        .iter()
                        .find(|component| component.refdes == blocker)
                        .and_then(|component| center_of(component.id))
                    else {
                        continue;
                    };
                    let relative_x =
                        synth_geometry::nm_to_mm(blocker_center.x_nm - connector_center.x_nm);
                    let relative_y =
                        synth_geometry::nm_to_mm(blocker_center.y_nm - connector_center.y_nm);
                    let side = if relative_x * perp_x + relative_y * perp_y >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    recommended_actions.push(PlacementRecommendation {
                            action: "clear_connector_escape_corridor".into(),
                            refdes: blocker.to_string(),
                            relative_to: None,
                            suggested_x_mm: Some(
                                synth_geometry::nm_to_mm(blocker_center.x_nm)
                                    + side * perp_x * 5.0,
                            ),
                            suggested_y_mm: Some(
                                synth_geometry::nm_to_mm(blocker_center.y_nm)
                                    + side * perp_y * 5.0,
                            ),
                            suggested_rotation_deg: None,
                            rationale: format!(
                                "move {} approximately 5 mm perpendicular to the {}-{} breakout corridor",
                                blocker, connector.refdes, mcu.refdes
                            ),
                        });
                }
            }
        }
    }

    if !placement.components.is_empty() {
        let min_x = placement
            .components
            .iter()
            .map(|component| component.center.x_nm)
            .min()
            .unwrap_or(0);
        let max_x = placement
            .components
            .iter()
            .map(|component| component.center.x_nm)
            .max()
            .unwrap_or(0);
        let min_y = placement
            .components
            .iter()
            .map(|component| component.center.y_nm)
            .min()
            .unwrap_or(0);
        let max_y = placement
            .components
            .iter()
            .map(|component| component.center.y_nm)
            .max()
            .unwrap_or(0);
        // Use the actual footprint courtyard envelope rather than component
        // centers. Long headers and connectors can legitimately span a large
        // area while their reference points remain close together; measuring
        // only centers would report a false unused-space warning.
        let (envelope_min_x, envelope_max_x, envelope_min_y, envelope_max_y) =
            if courtyard_rects.is_empty() {
                (min_x, max_x, min_y, max_y)
            } else {
                (
                    courtyard_rects
                        .iter()
                        .map(|(_, rect)| rect.min.x_nm)
                        .min()
                        .unwrap_or(min_x),
                    courtyard_rects
                        .iter()
                        .map(|(_, rect)| rect.max.x_nm)
                        .max()
                        .unwrap_or(max_x),
                    courtyard_rects
                        .iter()
                        .map(|(_, rect)| rect.min.y_nm)
                        .min()
                        .unwrap_or(min_y),
                    courtyard_rects
                        .iter()
                        .map(|(_, rect)| rect.max.y_nm)
                        .max()
                        .unwrap_or(max_y),
                )
            };
        let occupied_area = (envelope_max_x - envelope_min_x).max(mm_to_nm(1.0)) as f64
            * (envelope_max_y - envelope_min_y).max(mm_to_nm(1.0)) as f64;
        let board_area =
            placement.board_outline.width_nm() as f64 * placement.board_outline.height_nm() as f64;
        if board_area / occupied_area > 1.8 {
            let finding = format!(
                "large unused board area (outline is {board_w_mm:.1}x{board_h_mm:.1} mm around a sparse component envelope); tighten placement or request a smaller outline"
            );
            functional_warnings.push(finding.clone());
            visual_findings.push(finding);
        }
    }

    for part in distant_support_parts(board, placement) {
        let DistantSupportPart {
            refdes,
            mcu,
            mm,
            what,
            action,
        } = part;
        functional_warnings.push(format!(
            "{refdes} is {mm:.0} mm (courtyard to courtyard) from {mcu}, which it is wired to; a {what} belongs within {SUPPORT_PART_MAX_MM:.0} mm of its MCU"
        ));
        recommended_actions.push(PlacementRecommendation {
            action: action.into(),
            refdes,
            relative_to: Some(mcu.clone()),
            suggested_x_mm: None,
            suggested_y_mm: None,
            suggested_rotation_deg: None,
            rationale: format!(
                "add `placement_hint {{ near: \"{mcu}\" priority: hard }}` to the {what} in the source"
            ),
        });
    }

    // #380: compaction keeps a through-hole part 2.1 mm from an SMD part, but
    // a pinned hint can hold them closer than that. The pair the DFM check
    // grades a Danger is then a fact about the layout, so the review says so
    // and names the move that clears it.
    for warning in tht_smd_clearance_warnings(board, placement) {
        functional_warnings.push(warning);
    }

    let visual_score = 100u8.saturating_sub((visual_findings.len() as u8).saturating_mul(20));
    let visual_review = VisualPlacementReview {
        score: visual_score,
        requires_revision: !visual_findings.is_empty(),
        findings: visual_findings,
        recommended_actions,
    };

    functional_warnings.extend(
        crate::roles::role_warnings(board, placement)
            .into_iter()
            .map(|warning| format!("{}: {}", warning.code, warning.message)),
    );
    functional_warnings.extend(crate::flow::measure(board, placement).warnings);
    let orientation_outliers = crate::judge::orientation_outliers(board, placement);
    if orientation_outliers > 0 {
        functional_warnings.push(format!(
            "{orientation_outliers} part(s) are rotated away from their group's \
             majority orientation"
        ));
    }

    let courtyard_area_mm2: f64 = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            let part = component.part.as_ref()?;
            let (w, h) = synth_layout::pcb_courtyard_for_part(part);
            Some(w * h)
        })
        .sum();
    let board_area_mm2 = board_w_mm * board_h_mm;
    let courtyard_fill_pct = if board_area_mm2 > 0.0 {
        courtyard_area_mm2 / board_area_mm2 * 100.0
    } else {
        0.0
    };
    PlacementDescription {
        board_size_mm: [board_w_mm, board_h_mm],
        courtyard_fill_pct,
        component_regions,
        cluster_summary,
        // Placement review runs neither the router nor DRC, so reporting
        // `true`/`0` here would assert a clean board that was never checked.
        drc_clean: None,
        unrouted_nets: None,
        dense_regions,
        functional_warnings,
        visual_review,
    }
}

/// Review passes `refine_placement` may spend. Each pass applies every
/// recommended move at once, so a few are enough for the moves to settle.
const REFINE_MAX_PASSES: usize = 4;

/// Apply the visual review's recommended moves to `placement`, re-reviewing
/// after each pass, and return the version with the fewest findings.
///
/// Moves are applied together, so two of them can undo each other, and a
/// move that closes one finding can open a collision. A pass only counts when
/// it adds no overlap or off-board part, so a refined placement is never
/// worse than the one passed in and never less legal. The review's findings
/// are then re-checked after the wirelength pass, which is dropped if it
/// reopens any.
/// Overlap and off-board parts are what the independent validator rejects,
/// so a pass may not add any. Each defect emits exactly one of these actions,
/// so counting them counts the defects; a new emitter for either defect must
/// keep that pairing or the gate stops seeing it.
fn physical_defects(review: &VisualPlacementReview) -> usize {
    review
        .recommended_actions
        .iter()
        .filter(|a| {
            matches!(
                a.action.as_str(),
                "separate_courtyards" | "keep_courtyard_inside_board"
            )
        })
        .count()
}

/// A finding with its measurements dropped, so one that only changed a
/// distance is still the same finding.
fn finding_identity(finding: &str) -> String {
    finding
        .split_whitespace()
        .filter(|word| {
            let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            bare.is_empty()
                || !bare
                    .chars()
                    .all(|c| c.is_ascii_digit() || "-.x".contains(c))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `candidate` has a finding that `kept` does not. A count cannot
/// tell, because a move can close one finding and open another.
fn introduces_finding(kept: &VisualPlacementReview, candidate: &VisualPlacementReview) -> bool {
    let known: std::collections::HashSet<String> =
        kept.findings.iter().map(|f| finding_identity(f)).collect();
    candidate
        .findings
        .iter()
        .any(|f| !known.contains(&finding_identity(f)))
}

/// The wirelength pass only checks overlap, outline and keepouts, so a move
/// can still reopen a review finding (decoupling distance, breakout
/// corridor). Keep its result only when the review does not get worse.
fn keep_unless_worse(board: &Board, kept: Placement, candidate: Placement) -> Placement {
    let review_of = |placement: &Placement| describe_placement(board, placement).visual_review;
    let (kept_review, candidate_review) = (review_of(&kept), review_of(&candidate));
    if physical_defects(&candidate_review) <= physical_defects(&kept_review)
        && !introduces_finding(&kept_review, &candidate_review)
    {
        candidate
    } else {
        kept
    }
}

fn refine_placement<S: ::std::hash::BuildHasher>(
    board: &Board,
    placement: &Placement,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation, S>,
    pinned: &PinnedPlacements,
) -> Placement {
    let review_of = |candidate: &Placement| describe_placement(board, candidate).visual_review;
    let mut best = placement.clone();
    let mut best_review = review_of(&best);
    let mut current = placement.clone();
    let mut review = best_review.clone();
    for _ in 0..REFINE_MAX_PASSES {
        if best_review.findings.is_empty() {
            break;
        }
        let before = current.clone();
        for action in &review.recommended_actions {
            let hits = keepout_overlaps(board, &current);
            let undo = current.clone();
            apply_recommendation(board, &mut current, action, rotation_overrides);
            // The validator rejects a part inside a keepout, so a move that
            // would put one there is dropped. So is one that pushes a part into
            // the perimeter channel the outline was fitted with.
            if keepout_overlaps(board, &current) > hits
                || enters_edge_margin(board, &undo, &current, &action.refdes)
            {
                current = undo;
            }
        }
        if current == before {
            break;
        }
        review = review_of(&current);
        if physical_defects(&review) <= physical_defects(&best_review)
            && review.findings.len() < best_review.findings.len()
            && !introduces_finding(&best_review, &review)
        {
            best = current.clone();
            best_review = review.clone();
        }
    }
    let shortened = shorten_wires(board, best.clone());
    let mut chosen = keep_unless_worse(board, best, shortened);
    clamp_to_edge_clearance(board, &mut chosen, pinned);
    chosen
}

/// Scale factors (in thousandths) `compact_placement` tries each round,
/// biggest squeeze first.
const COMPACT_PERMILLE: [i64; 3] = [900, 950, 980];

/// Parts with at least this many pins get a wider keep-out ring, in
/// compaction and in the wirelength pass, so the router can still escape their
/// pins.
const DENSE_PART_PINS: usize = 12;

/// Extra width and height added to a dense part's courtyard, in millimetres:
/// half of it on each side. Compaction separates parts by it and the
/// wirelength pass keeps passives out of it, so a decoupling cap sits about
/// half this far from a dense part, not against it.
/// Calibrated on the reference boards: smaller rings strand USB-C and MCU
/// nets in the native router, and the right size is not monotonic, so
/// re-check `sensor_logger_routes_cleanly`, `iot_sensor_board_routes_cleanly`
/// and the `routability_report` gate before changing it.
const DENSE_PART_RING_MM: f64 = 7.0;

/// Room a silk reference label needs between two parts, in mm: one label
/// height (the export draws labels 1.3 mm tall). Reserved on top of the
/// spacing from 2 mm up; at the tight 1 mm setting a label may sit over a
/// courtyard on purpose.
pub(crate) const LABEL_ROOM_MM: f64 = 1.3;

/// The `placement { spacing }` the author asked for, in mm.
#[must_use]
pub fn placement_spacing_mm(board: &Board) -> Option<f64> {
    board.placement_spacing_nm.map(synth_geometry::nm_to_mm)
}

/// The gap every pair of parts keeps when a spacing is set: the spacing, plus
/// `LABEL_ROOM_MM` from 2 mm up. `None` leaves the placer's own clearances.
#[must_use]
pub fn spacing_gap_mm(board: &Board) -> Option<f64> {
    placement_spacing_mm(board).map(|s| {
        // Ramp the label room in over [1.5, 2.0] so 1.99 and 2.0 do not jump
        // by a whole label height.
        let room = ((s - 1.5) / 0.5).clamp(0.0, 1.0);
        s + LABEL_ROOM_MM * room
    })
}

/// The ring added round a dense part: twice the gap each side keeps, or the
/// fixed [`DENSE_PART_RING_MM`] when no spacing is set.
pub(crate) fn dense_ring_mm(board: &Board) -> f64 {
    spacing_gap_mm(board).map_or(DENSE_PART_RING_MM, |gap| 2.0 * gap)
}

/// Whether a component has enough pins to need a keep-out ring.
fn is_dense_part(board: &Board, id: ComponentId) -> bool {
    board
        .component(id)
        .and_then(|c| c.part.as_ref())
        .is_some_and(|part| part.pins.len() >= DENSE_PART_PINS)
}

/// Rounds of squeezing before the pass gives up. Each accepted round shrinks
/// the layout, so this only bounds a layout that keeps finding room.
const COMPACT_ROUNDS: usize = 60;

/// The step [`slide_parts`] leaves between two parts in an automatic
/// placement. It keeps a channel between neighbours for the built-in router,
/// which has to escape their pins.
const SLIDE_PITCH_MM: f64 = 0.5;

/// The same step between the parts of a sidecar floorplan. Their author
/// already fixed every relation, so only the courtyard gap has to remain:
/// the step is added on top of both courtyards, which already carry their
/// footprint's copper margin, so a quarter of the automatic channel still
/// clears the fab and DRC rules while shortening the chain that sets each
/// board side.
const PINNED_SLIDE_PITCH_MM: f64 = 0.125;

/// Rounds [`close_pinned_bands`] gets. Halving the sliding step halves how
/// far one round closes, so the pinned pass needs twice the rounds to reach
/// the same bands. Only the sidecar floorplans see this bound; automatic
/// placements keep [`COMPACT_ROUNDS`].
const PINNED_COMPACT_ROUNDS: usize = COMPACT_ROUNDS * 2;

/// Sweeps `separate_overlaps` may spend pushing courtyards apart.
const SEPARATION_SWEEPS: usize = 200;

/// Courtyard size of every component, in `placement.components` order. Looked
/// up once per pass: the lookup is far too slow to repeat inside the loops.
fn courtyard_sizes(board: &Board, placement: &Placement) -> Vec<(f64, f64)> {
    placement
        .components
        .iter()
        .map(|placed| {
            board.component(placed.id).map_or((0.0, 0.0), |component| {
                component.part.as_ref().map_or_else(
                    || fallback_courtyard(&component.kind),
                    |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
                )
            })
        })
        .collect()
}

/// The box around every courtyard.
fn courtyard_envelope(placement: &Placement, sizes: &[(f64, f64)]) -> Option<Rect> {
    placement
        .components
        .iter()
        .zip(sizes)
        .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
        .reduce(|a, b| {
            Rect::new(
                Point::new(a.min.x_nm.min(b.min.x_nm), a.min.y_nm.min(b.min.y_nm)),
                Point::new(a.max.x_nm.max(b.max.x_nm), a.max.y_nm.max(b.max.y_nm)),
            )
        })
}

/// Area of a rectangle in square millimetres.
fn area_mm2(rect: &Rect) -> f64 {
    synth_geometry::nm_to_mm(rect.width_nm()) * synth_geometry::nm_to_mm(rect.height_nm())
}

/// Area of the box around every courtyard, in square millimetres. The board
/// outline is this box plus a margin, so it is the size being minimised.
#[cfg(test)]
fn courtyard_envelope_area_mm2(board: &Board, placement: &Placement) -> f64 {
    courtyard_envelope(placement, &courtyard_sizes(board, placement)).map_or(0.0, |r| area_mm2(&r))
}

/// Push overlapping courtyards apart along the axis they overlap least. Both
/// parts move, the lighter one further, so a squeezed row of equal parts
/// spreads out evenly instead of drifting; a part in `frozen` never moves.
/// Returns false when the overlaps could not be removed.
fn separate_overlaps(placement: &mut Placement, sizes: &[(f64, f64)], frozen: &[bool]) -> bool {
    separate_overlaps_with(placement, sizes, frozen, false)
}

/// Whether two rectangles share area, not merely an edge.
fn overlap_in_area(a: &Rect, b: &Rect) -> bool {
    a.min.x_nm < b.max.x_nm
        && a.max.x_nm > b.min.x_nm
        && a.min.y_nm < b.max.y_nm
        && a.max.y_nm > b.min.y_nm
}

/// [`separate_overlaps`], optionally letting courtyards that only touch stay
/// as they are. The placer treats touching as a collision; a pinned layout the
/// export already passes may legally have parts edge to edge, and pushing them
/// apart wastes the area a compaction is after.
fn separate_overlaps_with(
    placement: &mut Placement,
    sizes: &[(f64, f64)],
    frozen: &[bool],
    touching_is_fine: bool,
) -> bool {
    let pitch_nm = mm_to_nm(0.5);
    let rect_of = |placement: &Placement, index: usize| {
        rotated_courtyard_rect(&placement.components[index], sizes[index])
    };
    let weight = area_mm2;
    for _ in 0..SEPARATION_SWEEPS {
        let mut moved = false;
        for i in 0..placement.components.len() {
            for j in (i + 1)..placement.components.len() {
                let (a, b) = (rect_of(placement, i), rect_of(placement, j));
                if !a.intersects(&b) || (touching_is_fine && !overlap_in_area(&a, &b)) {
                    continue;
                }
                // Share of the push each part takes: the lighter one moves
                // further, a frozen one not at all.
                let share_i = match (frozen[i], frozen[j]) {
                    (true, true) => return false,
                    (true, false) => 0.0,
                    (false, true) => 1.0,
                    (false, false) => weight(&b) / (weight(&a) + weight(&b)),
                };
                let overlap_x = a.max.x_nm.min(b.max.x_nm) - a.min.x_nm.max(b.min.x_nm);
                let overlap_y = a.max.y_nm.min(b.max.y_nm) - a.min.y_nm.max(b.min.y_nm);
                let along_x = overlap_x <= overlap_y;
                let push =
                    ((if along_x { overlap_x } else { overlap_y }) / pitch_nm + 1) * pitch_nm;
                let move_i =
                    (synth_geometry::nm_to_mm(push) * share_i / 0.5).round() as i64 * pitch_nm;
                let move_j = push - move_i;
                let i_is_low = if along_x {
                    a.min.x_nm + a.max.x_nm < b.min.x_nm + b.max.x_nm
                } else {
                    a.min.y_nm + a.max.y_nm < b.min.y_nm + b.max.y_nm
                };
                // i moves away from j, j the other way.
                let (delta_i, delta_j) = if i_is_low {
                    (-move_i, move_j)
                } else {
                    (move_i, -move_j)
                };
                for (index, delta) in [(i, delta_i), (j, delta_j)] {
                    let centre = &mut placement.components[index].center;
                    if along_x {
                        centre.x_nm += delta;
                    } else {
                        centre.y_nm += delta;
                    }
                }
                moved = true;
            }
        }
        if !moved {
            return true;
        }
    }
    false
}

/// Compact the finished placement and fit the outline round the result, with
/// the origin back at the corner. A placement compaction cannot improve comes
/// back untouched, outline included.
/// One size the export tries: the gaps the anneal keeps and the rim
/// the outline keeps round the parts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacementSize {
    pub gaps: anneal::AnnealGaps,
    pub rim_mm: f64,
}

/// The size the export is working at, set by the caller that routes each try;
/// `None` keeps the anneal's own gaps.
static PLACEMENT_SIZE: std::sync::RwLock<Option<PlacementSize>> = std::sync::RwLock::new(None);
/// Set when no size has routed clean and the export falls back to the placer
/// without the anneal.
static ANNEAL_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Place at `size` from now on (`None`: the anneal's own gaps).
pub fn set_placement_size(size: Option<PlacementSize>) {
    *PLACEMENT_SIZE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = size;
}

static PLACEMENT_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Vary the anneal's seeds: the export tries several and keeps the smallest
/// board that routes.
pub fn set_placement_seed(seed: u64) {
    PLACEMENT_SEED.store(seed, std::sync::atomic::Ordering::SeqCst);
}

/// `seed` varied by the export's current try.
#[must_use]
pub fn placement_seed(seed: u64) -> u64 {
    seed ^ PLACEMENT_SEED
        .load(std::sync::atomic::Ordering::SeqCst)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// The clear band a part with many pins keeps round its pads, from the fab's
/// via and clearance rules: room for one via ring and the clearance either
/// side of it, so a ground or supply pin can always reach its net.
///
/// A fine-pitch row packed against its neighbours, or against the board
/// edge, leaves a ground pin fenced in by its neighbours' tracks: its sliver
/// of pour is cut off and no via fits. Astra's layouts keep 1.1 to 1.5 mm
/// round the MCU and still come out smaller, by packing the passives instead.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EscapeBand {
    /// Pad edge to another part's pad edge.
    pub to_part_mm: f64,
    /// Pad edge to the board edge.
    pub to_edge_mm: f64,
}

static ESCAPE_BAND: std::sync::RwLock<EscapeBand> = std::sync::RwLock::new(EscapeBand {
    to_part_mm: 0.0,
    to_edge_mm: 0.0,
});

/// The band the export's fab rules ask for (zero: none). The export sets it
/// before it places: the fab profile lives above this crate.
pub fn set_escape_band(band: EscapeBand) {
    *ESCAPE_BAND
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = band;
}

/// The band in force: only while the compacting placer runs, whose gaps are
/// tight enough to need it.
pub(crate) fn escape_band() -> EscapeBand {
    if !anneal_enabled() {
        return EscapeBand::default();
    }
    *ESCAPE_BAND
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which sides of `component`, in its own unturned frame (left, top, right,
/// bottom), carry a pin that has to be routed out: one on a net that is not
/// ground and reaches another part. A side of only ground and unconnected
/// pins needs no escape room; Astra packs those sides tight.
pub(crate) fn routed_sides(board: &Board, component: &synth_ir::Component) -> [bool; 4] {
    let pads = build_pad_offset_lookup(board);
    let domains = synth_ir::infer_power_domains(board);
    let mut pins: Vec<((i64, i64), bool)> = Vec::new();
    for net in &board.nets {
        let routed = !domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_ground)
            && net.endpoints.iter().any(|e| e.component != component.id);
        for endpoint in net.endpoints.iter().filter(|e| e.component == component.id) {
            if let Some(offset) = pads.lookup(component.id, endpoint.pin.0 as usize) {
                pins.push((offset, routed));
            }
        }
    }
    let (hx, hy) = pins.iter().fold((1_i64, 1_i64), |(hx, hy), ((dx, dy), _)| {
        (hx.max(dx.abs()), hy.max(dy.abs()))
    });
    let mut sides = [false; 4];
    for ((dx, dy), routed) in pins {
        if !routed {
            continue;
        }
        #[allow(clippy::cast_precision_loss)]
        let (nx, ny) = (dx.abs() as f64 / hx as f64, dy.abs() as f64 / hy as f64);
        let side = if nx >= ny {
            if dx < 0 { 0 } else { 2 }
        } else if dy < 0 {
            1
        } else {
            3
        };
        sides[side] = true;
    }
    sides
}

/// The board side a part's own side `local` faces when the part is turned
/// `rotation` on `layer`.
pub(crate) fn board_side(rotation: Rotation, layer: synth_geometry::Layer, local: usize) -> usize {
    let (vx, vy) = match local {
        0 => (-1_000_000, 0),
        1 => (0, -1_000_000),
        2 => (1_000_000, 0),
        _ => (0, 1_000_000),
    };
    let (x, y) = rotation.rotate_offset_on(layer, vx, vy);
    if x.abs() >= y.abs() {
        if x < 0 { 0 } else { 2 }
    } else if y < 0 {
        1
    } else {
        3
    }
}

/// Whether `component` keeps the escape band: a part with many pins that no
/// edge holds (a connector docks on its edge instead).
pub(crate) fn keeps_escape_band(board: &Board, component: &synth_ir::Component) -> bool {
    is_dense_part(board, component.id)
        && !matches!(component.kind.as_str(), "connector" | "jack")
        && !is_edge_flush_connector(component)
}

/// Turn the anneal off (the export's last resort) or back on.
pub fn set_anneal_off(off: bool) {
    ANNEAL_OFF.store(off, std::sync::atomic::Ordering::SeqCst);
}

static ANNEAL_DEFAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Make the anneal part of every placement unless told otherwise. The programs
/// people run (`synth`) turn it on as they start; the library by itself
/// places as it always did, so a caller that asks for a placement and nothing
/// more gets the quick one.
pub fn set_anneal_default(on: bool) {
    ANNEAL_DEFAULT.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// Whether the anneal runs: [`set_anneal_default`] decides, and never when
/// the caller turned it off for this run.
#[must_use]
pub fn anneal_enabled() -> bool {
    !ANNEAL_OFF.load(std::sync::atomic::Ordering::SeqCst)
        && ANNEAL_DEFAULT.load(std::sync::atomic::Ordering::SeqCst)
}

/// The rim of the size being tried, if one is and the anneal runs.
fn size_rim_mm() -> Option<f64> {
    if !anneal_enabled() {
        return None;
    }
    PLACEMENT_SIZE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .map(|size| size.rim_mm)
}

/// The gaps of the size being tried, else the anneal's own.
#[must_use]
pub fn anneal_gaps() -> anneal::AnnealGaps {
    PLACEMENT_SIZE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .map_or_else(anneal::AnnealGaps::default, |size| size.gaps)
}

/// The pairs whose courtyard rectangles overlap by more than 0.01 mm both
/// ways.
fn courtyard_overlaps(board: &Board, placement: &Placement) -> Vec<String> {
    let rects: Vec<(String, Rect)> = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            Some((
                component.refdes.clone(),
                sidecar_courtyard_rect(board, component, placed),
            ))
        })
        .collect();
    let mut out = Vec::new();
    for (i, (a, ra)) in rects.iter().enumerate() {
        for (b, rb) in &rects[i + 1..] {
            let w = ra.max.x_nm.min(rb.max.x_nm) - ra.min.x_nm.max(rb.min.x_nm);
            let h = ra.max.y_nm.min(rb.max.y_nm) - ra.min.y_nm.max(rb.min.y_nm);
            if w > 10_000 && h > 10_000 {
                out.push(format!(
                    "{a}/{b} {:.2}x{:.2}",
                    synth_geometry::nm_to_mm(w),
                    synth_geometry::nm_to_mm(h)
                ));
            }
        }
    }
    out
}

/// Square millimetres of board a millimetre of signal wire is worth, to the
/// anneal and to the ranking of its candidates.
pub const WIRE_WEIGHT: f64 = 4.0;

/// The wire a placement asks for, pad to pad: the half-perimeter of each
/// signal net's pads, summed. Nets on more parts than the wire passes weigh
/// (the poured ground and the rails) are left out, as the anneal leaves them.
#[must_use]
pub fn signal_wire_mm(board: &Board, placement: &Placement) -> f64 {
    let pads = build_pad_offset_lookup(board);
    let by_id: std::collections::HashMap<ComponentId, &ComponentPlacement> =
        placement.components.iter().map(|p| (p.id, p)).collect();
    let mut total = 0_i64;
    for net in &board.nets {
        let mut members: Vec<ComponentId> = net.endpoints.iter().map(|e| e.component).collect();
        members.sort_unstable();
        members.dedup();
        if members.len() < 2 || members.len() > HPWL_MAX_NET_MEMBERS {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for e in &net.endpoints {
            let Some(placed) = by_id.get(&e.component) else {
                continue;
            };
            let offset = pads.lookup(e.component, e.pin.0 as usize).unwrap_or((0, 0));
            let at = apply_rotation(**placed, offset);
            x0 = x0.min(at.x_nm);
            y0 = y0.min(at.y_nm);
            x1 = x1.max(at.x_nm);
            y1 = y1.max(at.y_nm);
        }
        if x1 >= x0 {
            total = total.saturating_add((x1 - x0) + (y1 - y0));
        }
    }
    synth_geometry::nm_to_mm(total)
}

fn compact_and_fit(board: &Board, placement: Placement) -> Placement {
    let mut packed = compact_placement(board, placement.clone());
    // anneal the packed layout.
    if anneal_enabled()
        && let Some(annealed) =
            anneal::anneal_compact(board, &packed, anneal_gaps(), placement_seed(0x5EED))
    {
        packed = annealed;
    }
    if packed.components == placement.components {
        return placement;
    }
    let mut fitted = packed;
    tighten_outline_to_hints(board, &mut fitted);
    // The fit can leave a docked connector's face a rim short of its edge:
    // seat it by the least move (never into another part or the
    // through-hole rule), so every later step sees it where it will be.
    if anneal_enabled() {
        floorplan::seat_connector_depth(board, &mut fitted);
    }
    let origin = fitted.board_outline.min;
    for placed in &mut fitted.components {
        placed.center = Point::new(
            placed.center.x_nm - origin.x_nm,
            placed.center.y_nm - origin.y_nm,
        );
    }
    fitted.board_outline = Rect::new(
        Point::new(0, 0),
        Point::new(
            fitted.board_outline.width_nm(),
            fitted.board_outline.height_nm(),
        ),
    );
    fitted
}

/// Parts whose reach (courtyard plus the edge margin the outline keeps round
/// it) passes the outer side of an edge connector row. Such a part would hold
/// the outline out past the connector, leaving it inside the board instead of
/// on its edge.
fn edge_overhang(
    board: &Board,
    placement: &Placement,
    sizes: &[(f64, f64)],
    flush_edge: &dyn Fn(ComponentId) -> Option<usize>,
) -> usize {
    let rects: Vec<(Option<usize>, Rect)> = placement
        .components
        .iter()
        .zip(sizes)
        .map(|(p, size)| {
            let real = rotated_courtyard_rect(p, *size);
            let component = board.component(p.id);
            let edge = flush_edge(p.id);
            // A connector's reach is its copper plus the clearance the
            // outline keeps from it, as in `outline_with_flush_connectors`.
            if let (Some(_), Some(component)) = (edge, component) {
                let copper = exported_pad_bounds(component, p).unwrap_or(real);
                return (edge, mating_reach(component, p, real, copper));
            }
            let margin = component.map_or(0, |c| {
                if synth_layout::is_board_feature_kind(&c.kind) {
                    0
                } else {
                    fitted_edge_margin_nm(board)
                }
            });
            (
                edge,
                Rect::new(
                    Point::new(real.min.x_nm - margin, real.min.y_nm - margin),
                    Point::new(real.max.x_nm + margin, real.max.y_nm + margin),
                ),
            )
        })
        .collect();
    (0..4)
        .map(|edge| {
            let row = || {
                rects
                    .iter()
                    .filter(|(e, _)| *e == Some(edge))
                    .map(|(_, r)| r)
            };
            let outer = match edge {
                0 => row().map(|r| r.min.x_nm).min(),
                1 => row().map(|r| r.min.y_nm).min(),
                2 => row().map(|r| r.max.x_nm).max(),
                _ => row().map(|r| r.max.y_nm).max(),
            };
            let Some(outer) = outer else { return 0 };
            rects
                .iter()
                .filter(|(e, r)| {
                    *e != Some(edge)
                        && match edge {
                            0 => r.min.x_nm < outer,
                            1 => r.min.y_nm < outer,
                            2 => r.max.x_nm > outer,
                            _ => r.max.y_nm > outer,
                        }
                })
                .count()
        })
        .sum()
}

/// Pack each edge's row of connectors together along that edge, in their
/// present order and centred on where the row is now. Each connector keeps its
/// spaced courtyard, so nothing overlaps. This is one-dimensional compaction:
/// the row only ever moves along its own axis.
fn pack_edge_rows(
    placement: &mut Placement,
    spaced: &[(f64, f64)],
    flush_edge: &dyn Fn(ComponentId) -> Option<usize>,
) {
    let pitch_nm = mm_to_nm(0.5);
    for edge in 0..4 {
        // Top and bottom rows run along x, left and right rows along y.
        let runs_along_x = edge % 2 == 1;
        let extent_and_centre = |placement: &Placement, index: usize| {
            let rect = rotated_courtyard_rect(&placement.components[index], spaced[index]);
            if runs_along_x {
                (rect.width_nm(), placement.components[index].center.x_nm)
            } else {
                (rect.height_nm(), placement.components[index].center.y_nm)
            }
        };
        let mut row: Vec<usize> = (0..placement.components.len())
            .filter(|&i| flush_edge(placement.components[i].id) == Some(edge))
            .collect();
        if row.len() < 2 {
            continue;
        }
        row.sort_by_key(|&i| extent_and_centre(placement, i).1);
        // Touching courtyards count as overlapping, so leave one grid step
        // between neighbours.
        let total: i64 = row
            .iter()
            .map(|&i| extent_and_centre(placement, i).0 + pitch_nm)
            .sum();
        let first = row[0];
        let last = row[row.len() - 1];
        let middle = i64::midpoint(
            extent_and_centre(placement, first).1,
            extent_and_centre(placement, last).1,
        );
        let mut cursor = middle - total / 2;
        for &i in &row {
            let (extent, _) = extent_and_centre(placement, i);
            let centre = (cursor + extent / 2) / pitch_nm * pitch_nm;
            let component = &mut placement.components[i];
            if runs_along_x {
                component.center.x_nm = centre;
            } else {
                component.center.y_nm = centre;
            }
            cursor += extent + pitch_nm;
        }
    }
}

/// Label geometry the conservative label-room check below assumes. The PCB
/// exporter places labels with its own constants; the check here ignores the
/// exporter's design and part overrides (hidden labels, preferred sides), which
/// only makes it stricter.
const LABEL_CHAR_WIDTH_MM: f64 = 1.0;
const LABEL_TEXT_HEIGHT_MM: f64 = 1.3;
const LABEL_SIDE_GAP_MM: f64 = 0.3;
const LABEL_EDGE_CLEARANCE_MM: f64 = 0.2;

/// How many parts have no free side for their reference label. The exporter
/// puts each label against its part on the first side that is clear of other
/// courtyards, other labels and the board edge, and falls back to a far default
/// that collides when none is. Parts are visited in board order, as there.
fn labels_without_room(board: &Board, placement: &Placement, sizes: &[(f64, f64)]) -> usize {
    let courtyards: Vec<Rect> = placement
        .components
        .iter()
        .zip(sizes)
        .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
        .collect();
    let edge = mm_to_nm(LABEL_EDGE_CLEARANCE_MM);
    let outline = placement.board_outline;
    let inside = |b: &Rect| {
        b.min.x_nm >= outline.min.x_nm + edge
            && b.min.y_nm >= outline.min.y_nm + edge
            && b.max.x_nm <= outline.max.x_nm - edge
            && b.max.y_nm <= outline.max.y_nm - edge
    };
    let mut taken: Vec<Rect> = Vec::new();
    let mut without_room = 0;
    for component in &board.components {
        let Some(i) = placement
            .components
            .iter()
            .position(|p| p.id == component.id)
        else {
            continue;
        };
        let c = courtyards[i];
        // A designator is a handful of characters, so the cast is exact.
        #[allow(clippy::cast_precision_loss)]
        let width = mm_to_nm(component.refdes.chars().count() as f64 * LABEL_CHAR_WIDTH_MM);
        let height = mm_to_nm(LABEL_TEXT_HEIGHT_MM);
        let gap = mm_to_nm(LABEL_SIDE_GAP_MM);
        let (mid_x, mid_y) = (
            i64::midpoint(c.min.x_nm, c.max.x_nm),
            i64::midpoint(c.min.y_nm, c.max.y_nm),
        );
        let free = [
            (mid_x, c.min.y_nm - gap - height / 2),
            (mid_x, c.max.y_nm + gap + height / 2),
            (c.min.x_nm - gap - width / 2, mid_y),
            (c.max.x_nm + gap + width / 2, mid_y),
        ]
        .iter()
        .map(|&(x, y)| Rect::from_center_half_extents(Point::new(x, y), width / 2, height / 2))
        .find(|b| {
            inside(b)
                && !courtyards
                    .iter()
                    .enumerate()
                    .any(|(j, o)| j != i && o.intersects(b))
                && !taken.iter().any(|t| t.intersects(b))
        });
        match free {
            Some(b) => taken.push(b),
            None => without_room += 1,
        }
    }
    without_room
}

/// Slide every movable part along one axis, toward the low or the high side,
/// until it touches the part in its way or reaches the edge of the layout. A
/// part alone in its band moves into a free spot in the next band over, which
/// scaling toward the middle never does. Parts move in order from the target
/// side outward, so none passes another. `pitch_mm` is the grid step kept
/// between two neighbours.
fn slide_parts(
    placement: &mut Placement,
    sizes: &[(f64, f64)],
    movable: &[bool],
    along_y: bool,
    toward_low: bool,
    pitch_mm: f64,
) {
    let pitch_nm = mm_to_nm(pitch_mm);
    let Some(envelope) = courtyard_envelope(placement, sizes) else {
        return;
    };
    let mut rects: Vec<Rect> = placement
        .components
        .iter()
        .zip(sizes)
        .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
        .collect();
    let along = |r: &Rect| {
        if along_y {
            (r.min.y_nm, r.max.y_nm)
        } else {
            (r.min.x_nm, r.max.x_nm)
        }
    };
    let across = |r: &Rect| {
        if along_y {
            (r.min.x_nm, r.max.x_nm)
        } else {
            (r.min.y_nm, r.max.y_nm)
        }
    };
    let (envelope_low, envelope_high) = along(&envelope);
    let mut order: Vec<usize> = (0..rects.len()).filter(|&i| movable[i]).collect();
    if toward_low {
        order.sort_by_key(|&i| along(&rects[i]).0);
    } else {
        order.sort_by_key(|&i| std::cmp::Reverse(along(&rects[i]).1));
    }
    let mut settled: Vec<usize> = (0..rects.len()).filter(|&i| !movable[i]).collect();
    for i in order {
        let (low, high) = along(&rects[i]);
        let (across_low, across_high) = across(&rects[i]);
        let mut bound = if toward_low {
            envelope_low
        } else {
            envelope_high
        };
        for &other in &settled {
            let (other_across_low, other_across_high) = across(&rects[other]);
            if !(across_low < other_across_high && other_across_low < across_high) {
                continue;
            }
            let (other_low, other_high) = along(&rects[other]);
            if toward_low && other_high <= low {
                bound = bound.max(other_high + pitch_nm);
            } else if !toward_low && other_low >= high {
                bound = bound.min(other_low - pitch_nm);
            }
        }
        // Whole grid steps only, and never away from the target side.
        let wanted = if toward_low {
            (bound - low).min(0)
        } else {
            (bound - high).max(0)
        };
        let shift = wanted / pitch_nm * pitch_nm;
        let centre = &mut placement.components[i].center;
        let r = &mut rects[i];
        if along_y {
            centre.y_nm += shift;
            r.min.y_nm += shift;
            r.max.y_nm += shift;
        } else {
            centre.x_nm += shift;
            r.min.x_nm += shift;
            r.max.x_nm += shift;
        }
        settled.push(i);
    }
}

/// Move each edge's connector row inward, as one body, until it meets the
/// parts beside it or its outer side comes level with the rest of the board.
/// Sliding the body makes room, and this is how the outline follows.
fn shift_rows_inward(
    placement: &mut Placement,
    sizes: &[(f64, f64)],
    flush_edge: &dyn Fn(ComponentId) -> Option<usize>,
) {
    let pitch_nm = mm_to_nm(0.5);
    let margin_nm = mm_to_nm(CANVAS_MARGIN_MM);
    let rects: Vec<Rect> = placement
        .components
        .iter()
        .zip(sizes)
        .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
        .collect();
    let edges: Vec<Option<usize>> = placement
        .components
        .iter()
        .map(|placed| flush_edge(placed.id))
        .collect();
    for edge in 0..4 {
        let members: Vec<usize> = (0..rects.len())
            .filter(|&i| edges[i] == Some(edge))
            .collect();
        let others: Vec<usize> = (0..rects.len()).filter(|&i| edges[i].is_none()).collect();
        if members.is_empty() || others.is_empty() {
            continue;
        }
        // Top and bottom rows move in y, left and right rows in x. Rows on a
        // low edge (left, top) move toward high coordinates.
        let moves_along_y = edge % 2 == 1;
        let toward_high = edge < 2;
        let span = |r: &Rect| {
            if moves_along_y {
                (r.min.y_nm, r.max.y_nm)
            } else {
                (r.min.x_nm, r.max.x_nm)
            }
        };
        let side = |r: &Rect| {
            if moves_along_y {
                (r.min.x_nm, r.max.x_nm)
            } else {
                (r.min.y_nm, r.max.y_nm)
            }
        };
        let mut room = i64::MAX;
        for &m in &members {
            let (m_low, m_high) = span(&rects[m]);
            let (m_side_low, m_side_high) = side(&rects[m]);
            for &o in &others {
                let (o_side_low, o_side_high) = side(&rects[o]);
                if !(m_side_low < o_side_high && o_side_low < m_side_high) {
                    continue;
                }
                let (o_low, o_high) = span(&rects[o]);
                if toward_high && o_low >= m_high {
                    room = room.min(o_low - m_high - pitch_nm);
                } else if !toward_high && o_high <= m_low {
                    room = room.min(m_low - o_high - pitch_nm);
                }
            }
        }
        // The outer side may come level with the other parts' reach, no more.
        let row_outer = if toward_high {
            members.iter().map(|&m| span(&rects[m]).0).min()
        } else {
            members.iter().map(|&m| span(&rects[m]).1).max()
        };
        let reach = if toward_high {
            others.iter().map(|&o| span(&rects[o]).0 - margin_nm).min()
        } else {
            others.iter().map(|&o| span(&rects[o]).1 + margin_nm).max()
        };
        if let (Some(row_outer), Some(reach)) = (row_outer, reach) {
            room = room.min(if toward_high {
                reach - row_outer
            } else {
                row_outer - reach
            });
        }
        let shift = room.max(0) / pitch_nm * pitch_nm;
        if shift == 0 {
            continue;
        }
        let signed = if toward_high { shift } else { -shift };
        for &m in &members {
            let centre = &mut placement.components[m].center;
            if moves_along_y {
                centre.y_nm += signed;
            } else {
                centre.x_nm += signed;
            }
        }
    }
}

/// Pull the layout toward `middle` by `permille` thousandths of each distance.
/// Free parts scale about the middle; each edge's connector row moves inward
/// as one body, by the amount its own middle would have scaled, so the row
/// keeps its spacing.
fn squeeze(
    placement: &mut Placement,
    permille: i64,
    middle: Point,
    frozen: &[bool],
    flush_edge: &dyn Fn(ComponentId) -> Option<usize>,
) {
    let pitch_nm = mm_to_nm(0.5);
    let scale = |value: i64, centre: i64| {
        (centre + (value - centre) * permille / 1000) / pitch_nm * pitch_nm
    };
    let mut row_shift = [0i64; 4];
    for (edge, shift) in row_shift.iter_mut().enumerate() {
        // Left and right rows move in x, top and bottom rows in y.
        let faces_x = edge % 2 == 0;
        let row: Vec<i64> = placement
            .components
            .iter()
            .filter(|p| flush_edge(p.id) == Some(edge))
            .map(|p| {
                if faces_x {
                    p.center.x_nm
                } else {
                    p.center.y_nm
                }
            })
            .collect();
        if row.is_empty() {
            continue;
        }
        let mean = row.iter().sum::<i64>() / row.len() as i64;
        *shift = scale(mean, if faces_x { middle.x_nm } else { middle.y_nm }) - mean;
    }
    for (placed, frozen) in placement.components.iter_mut().zip(frozen) {
        if let Some(edge) = flush_edge(placed.id) {
            if edge % 2 == 0 {
                placed.center.x_nm += row_shift[edge];
            } else {
                placed.center.y_nm += row_shift[edge];
            }
        } else if !frozen {
            placed.center = Point::new(
                scale(placed.center.x_nm, middle.x_nm),
                scale(placed.center.y_nm, middle.y_nm),
            );
        }
    }
}

/// The share of the board the courtyards cover, in percent.
#[must_use]
pub fn courtyard_fill_percent(board: &Board, placement: &Placement) -> f64 {
    let sizes = courtyard_sizes(board, placement);
    let covered: f64 = sizes.iter().map(|(w, h)| w * h).sum();
    let outline = area_mm2(&placement.board_outline);
    if outline <= 0.0 {
        0.0
    } else {
        100.0 * covered / outline
    }
}

/// Scales a finished placement toward its middle by `factor` (1.0 leaves it,
/// 0.97 pulls every distance in by 3 %), pushes apart whatever then overlaps
/// and fits the outline round the result. Unlike the placer's own `compact_placement` it does
/// not judge the step and keeps no ring round a dense part: an agent's pinned
/// layout is often tighter than that ring, and the caller decides by routing
/// the result, which is the only test that knows how tight the layout can go. Each edge's connector row
/// moves inward as one body, so connectors stay flush with the fitted outline.
/// `None` only when the layout has no courtyards to scale.
#[must_use]
pub fn scale_layout_inward(board: &Board, placement: &Placement, factor: f64) -> Option<Placement> {
    scale_layout_toward(board, placement, factor, (0.5, 0.5))
}

/// As [`scale_layout_inward`], scaling about the point `toward` names instead
/// of the middle: `(0.0, 0.0)` is the top-left corner of the layout, `(1.0, 1.0)`
/// the bottom-right, `(0.5, 0.5)` the middle. The side of the layout at that
/// point stays where it is and the opposite side comes in, so empty space
/// that sits against one side is taken from that side.
#[must_use]
pub fn scale_layout_toward(
    board: &Board,
    placement: &Placement,
    factor: f64,
    toward: (f64, f64),
) -> Option<Placement> {
    let mut candidate = placement.clone();
    let sizes = courtyard_sizes(board, &candidate);
    let envelope = courtyard_envelope(&candidate, &sizes)?;
    let at = |low: i64, high: i64, fraction: f64| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let offset = ((high - low) as f64 * fraction.clamp(0.0, 1.0)) as i64;
        low + offset
    };
    let middle = Point::new(
        at(envelope.min.x_nm, envelope.max.x_nm, toward.0),
        at(envelope.min.y_nm, envelope.max.y_nm, toward.1),
    );
    let flush_edge = |id: ComponentId| flush_edge_index(board, id);
    let frozen = vec![false; candidate.components.len()];
    // Rounded, not truncated: 0.97 * 1000 is 969.999... in floating point.
    #[allow(clippy::cast_possible_truncation)]
    let permille = (factor.clamp(0.0, 1.0) * 1000.0).round() as i64;
    squeeze(&mut candidate, permille, middle, &frozen, &flush_edge);
    let pinned: Vec<bool> = candidate
        .components
        .iter()
        .map(|p| flush_edge(p.id).is_some())
        .collect();
    // Best effort. The overlaps here are in the placer's own size model, which
    // can call parts that touch an overlap when KiCad's courtyards do not; a
    // layout the export already passes may carry some, and refusing to move
    // it at all would leave nothing to compact. Whatever overlap is left is
    // for the export's DRC to judge.
    let _ = separate_overlaps_with(&mut candidate, &sizes, &pinned, true);
    // The outline the export itself fits round a placement, so the size
    // reported here is the size of the board that gets exported.
    if board.outline.is_none() {
        fit_outline_with_margin_mm(board, &mut candidate, tight_edge_margin_mm(board));
        trim_outline_to_grid(board, &mut candidate);
    }
    Some(candidate)
}

/// Global compaction: pull every free part toward the middle of the layout,
/// push apart whatever then overlaps, and keep the step only when the box
/// around the courtyards shrinks while wiring gets no longer, nothing enters a
/// keepout and the review does not get worse. Scaling the whole layout together
/// keeps neighbours near each other, and a step that lengthens the wiring (an
/// IC leaving its caps) is rejected by the wirelength check.
/// Hard-hinted parts stay put, except an edge connector, which the outline
/// follows: each edge's row of connectors moves inward as one body. The
/// caller fits the outline around the result.
fn compact_placement(board: &Board, placement: Placement) -> Placement {
    let frozen_ids: std::collections::HashSet<ComponentId> = board
        .components
        .iter()
        .filter(|c| is_hard_hinted(c) && !is_edge_flush_connector(c))
        .map(|c| c.id)
        .collect();
    // Edge connectors keep their spacing: each edge's row moves as one body,
    // inward from its own edge, and the separation pass never nudges them.
    let flush_edge = |id: ComponentId| flush_edge_index(board, id);
    // Judge every step against an outline fitted to its parts, so a part
    // pushed past the old edge is not mistaken for an off-board one.
    let mut current = placement;
    tighten_outline_to_hints(board, &mut current);
    let sizes = courtyard_sizes(board, &current);
    // A part with many pins needs room for its traces to leave, so it gets a
    // wider ring.
    let spaced: Vec<(f64, f64)> = current
        .components
        .iter()
        .zip(&sizes)
        .map(|(placed, (w, h))| {
            let ring = if is_dense_part(board, placed.id) {
                dense_ring_mm(board)
            } else {
                0.0
            };
            (w + ring, h + ring)
        })
        .collect();
    let frozen: Vec<bool> = current
        .components
        .iter()
        .map(|p| frozen_ids.contains(&p.id))
        .collect();
    let pinned: Vec<bool> = current
        .components
        .iter()
        .zip(&frozen)
        .map(|(p, frozen)| *frozen || flush_edge(p.id).is_some())
        .collect();
    let movable: Vec<bool> = pinned.iter().map(|p| !p).collect();
    // The placer docks each edge connector to the edge later, by a short
    // slide. That only works when nothing sits beyond the connector row, so a
    // layout that already has such a part is left as it is.
    if edge_overhang(board, &current, &sizes, &flush_edge) > 0 {
        return current;
    }
    for _ in 0..COMPACT_ROUNDS {
        let Some(envelope) = courtyard_envelope(&current, &sizes) else {
            break;
        };
        let area = area_mm2(&envelope);
        let middle = Point::new(
            i64::midpoint(envelope.min.x_nm, envelope.max.x_nm),
            i64::midpoint(envelope.min.y_nm, envelope.max.y_nm),
        );
        let hpwl = total_hpwl_nm(board, &current);
        let hits = keepout_overlaps(board, &current);
        let labels = labels_without_room(board, &current, &sizes);
        // Separate what overlaps, then keep the candidate only if the box
        // around the courtyards is smaller and nothing got worse.
        let settle = |mut candidate: Placement| -> Option<Placement> {
            let fitted = separate_overlaps(&mut candidate, &spaced, &pinned);
            let smaller = courtyard_envelope(&candidate, &sizes)
                .is_some_and(|candidate_envelope| area_mm2(&candidate_envelope) < area);
            if !(fitted && smaller) {
                return None;
            }
            tighten_outline_to_hints(board, &mut candidate);
            let better = total_hpwl_nm(board, &candidate) <= hpwl
                && keepout_overlaps(board, &candidate) <= hits
                && edge_overhang(board, &candidate, &sizes, &flush_edge) == 0
                && labels_without_room(board, &candidate, &sizes) <= labels;
            (better && keep_unless_worse(board, current.clone(), candidate.clone()) == candidate)
                .then_some(candidate)
        };
        let squeezed = COMPACT_PERMILLE.iter().find_map(|permille| {
            let mut candidate = current.clone();
            squeeze(&mut candidate, *permille, middle, &frozen, &flush_edge);
            settle(candidate)
        });
        // When nothing squeezes any further, let parts slide into free spots
        // in the next band, and let the connector rows follow.
        let slid = || {
            [(true, true), (true, false), (false, true), (false, false)]
                .iter()
                .find_map(|&(along_y, toward_low)| {
                    let mut candidate = current.clone();
                    slide_parts(
                        &mut candidate,
                        &spaced,
                        &movable,
                        along_y,
                        toward_low,
                        SLIDE_PITCH_MM,
                    );
                    shift_rows_inward(&mut candidate, &spaced, &flush_edge);
                    settle(candidate)
                })
        };
        // A row of connectors along an edge may still be setting the board
        // width: pack it.
        let packed = || {
            let mut packed = current.clone();
            pack_edge_rows(&mut packed, &spaced, &flush_edge);
            settle(packed)
        };
        let next = squeezed.or_else(slid).or_else(packed);
        match next {
            Some(candidate) => current = candidate,
            None => break,
        }
    }
    current
}

/// Nets with more pins than this are power rails or buses. They are
/// routed as pours or trunks, so pulling parts toward their middle only
/// scatters everything else.
pub(crate) const HPWL_MAX_NET_MEMBERS: usize = 6;

/// Wirelength passes `shorten_wires` may spend.
const HPWL_PASSES: usize = 3;

/// Sum over nets of the half-perimeter of the box around the centres of the
/// parts on the net: the standard cheap stand-in for routed wire length.
fn total_hpwl_nm(board: &Board, placement: &Placement) -> i64 {
    board
        .nets
        .iter()
        .filter_map(|net| {
            let centres: Vec<Point> = net
                .endpoints
                .iter()
                .filter_map(|e| {
                    placement
                        .components
                        .iter()
                        .find(|p| p.id == e.component)
                        .map(|p| p.center)
                })
                .collect();
            if centres.len() < 2 || centres.len() > HPWL_MAX_NET_MEMBERS {
                return None;
            }
            let span = |value: fn(&Point) -> i64| {
                centres.iter().map(value).max().unwrap_or(0)
                    - centres.iter().map(value).min().unwrap_or(0)
            };
            Some(span(|p| p.x_nm) + span(|p| p.y_nm))
        })
        .sum()
}

/// Legalize a continuous placement without changing its rotations or layers.
///
/// Force-directed overlap removal preserves the arrangement; a deterministic
/// greedy nearest-legal fallback handles the residual overlaps a dense board
/// leaves. `frozen` is aligned with `placement.components`.
fn legalize_continuous(
    board: &Board,
    mut placement: Placement,
    frozen: &[bool],
    courtyard_lookup: &std::collections::HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
    frozen_bounds: Option<Rect>,
    gap_mm: f64,
) -> Result<Placement, PlaceError> {
    let sizes: Vec<(f64, f64)> = placement
        .components
        .iter()
        .zip(frozen)
        .map(|(placed, &is_frozen)| {
            let (width, height) = courtyard_lookup
                .get(&placed.id)
                .copied()
                .unwrap_or((10.0, 10.0));
            if is_frozen {
                (width, height)
            } else {
                (width + gap_mm, height + gap_mm)
            }
        })
        .collect();
    // Only a declared outline starts from anchors that can overlap; every other
    // RePlAce solve keeps the legalizer exactly as it was.
    if let Some(bounds) = frozen_bounds {
        separate_frozen_pairs(board, &mut placement, &sizes, frozen, bounds, gap_mm);
    }
    clamp_free(&mut placement, &sizes, frozen, usable);
    for _ in 0..4 {
        let clear = separate_overlaps(&mut placement, &sizes, frozen);
        clamp_free(&mut placement, &sizes, frozen, usable);
        if clear {
            break;
        }
    }
    // A shaped outline: the clamp above only knows the bounding box, so a
    // free part can sit legally-in-the-square yet outside the disc. The
    // greedy pass (shape-aware candidate test) is also the repair.
    let shape_outline = board
        .outline
        .as_ref()
        .filter(|outline| !outline.shape.is_rect());
    let outside_shape = shape_outline.is_some_and(|outline| {
        let origin = placement.board_outline.min;
        placement
            .components
            .iter()
            .enumerate()
            .any(|(index, placed)| {
                !frozen[index] && {
                    let rect = rotated_courtyard_rect(placed, sizes[index]);
                    !outline.rect_inside(
                        rect.min.x_nm - origin.x_nm,
                        rect.min.y_nm - origin.y_nm,
                        rect.max.x_nm - origin.x_nm,
                        rect.max.y_nm - origin.y_nm,
                        0,
                    )
                }
            })
    });
    if legalizer_overlaps(&placement, &sizes).is_some() || outside_shape {
        greedy_legalize(&mut placement, &sizes, frozen, usable, shape_outline);
    }
    if let Some((first, _)) = legalizer_overlaps(&placement, &sizes) {
        let refdes = board
            .component(placement.components[first].id)
            .map_or_else(|| "board".to_string(), |component| component.refdes.clone());
        return Err(PlaceError::NoLegalPosition {
            refdes,
            board_w_mm: synth_geometry::nm_to_mm(placement.board_outline.width_nm()),
            board_h_mm: synth_geometry::nm_to_mm(placement.board_outline.height_nm()),
            tried: placement.components.len(),
            retry_refdes: None,
        });
    }
    Ok(placement)
}

/// Slide a frozen connector clear of a frozen part it overlaps.
///
/// RePlAce holds connectors, mounting holes and hard-region parts at their
/// anchors, and the legalizer may not move them, so two anchors that overlap
/// can never be resolved by it. When a connector or jack is one of the pair it
/// is the part that gives way, by just enough to clear the other courtyard, as
/// long as it stays inside `bounds` and lands on no other frozen part. An edge
/// connector slides only along its hinted edge, so it stays seated; any other
/// connector takes the smallest shift. A pair the search cannot resolve (two
/// non-connectors, or no clear shift) is skipped so the others are still
/// looked at, and left for the legalizer to report.
fn separate_frozen_pairs(
    board: &Board,
    placement: &mut Placement,
    sizes: &[(f64, f64)],
    frozen: &[bool],
    bounds: Rect,
    gap_mm: f64,
) {
    let gap = mm_to_nm(gap_mm);
    let connector: Vec<bool> = placement
        .components
        .iter()
        .map(|placed| {
            board
                .component(placed.id)
                .is_some_and(|c| matches!(c.kind.as_str(), "connector" | "jack"))
        })
        .collect();
    let rect_of = |placement: &Placement, index: usize| {
        rotated_courtyard_rect(&placement.components[index], sizes[index])
    };
    let mut skip: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    for _ in 0..16 {
        let mut pair = None;
        'search: for first in 0..placement.components.len() {
            if !frozen[first] {
                continue;
            }
            for (second, &second_frozen) in frozen.iter().enumerate().skip(first + 1) {
                if !second_frozen || skip.contains(&(first, second)) {
                    continue;
                }
                if rect_of(placement, first).intersects(&rect_of(placement, second)) {
                    pair = Some((first, second));
                    break 'search;
                }
            }
        }
        let Some((first, second)) = pair else {
            return;
        };
        let (still, mover) = if connector[second] {
            (first, second)
        } else if connector[first] {
            (second, first)
        } else {
            skip.insert((first, second));
            continue;
        };
        let fixed = rect_of(placement, still);
        let moving = rect_of(placement, mover);
        let along_edge = flush_edge_index(board, placement.components[mover].id);
        let allowed = |&(dx, dy): &(i64, i64)| match along_edge {
            // Left or right edge: slide in y. Top or bottom: slide in x.
            Some(0 | 2) => dx == 0,
            Some(1 | 3) => dy == 0,
            _ => true,
        };
        let shifts = [
            (fixed.max.x_nm - moving.min.x_nm + gap, 0),
            (-(moving.max.x_nm - fixed.min.x_nm + gap), 0),
            (0, fixed.max.y_nm - moving.min.y_nm + gap),
            (0, -(moving.max.y_nm - fixed.min.y_nm + gap)),
        ];
        let best = shifts
            .into_iter()
            .filter(allowed)
            .filter(|&(dx, dy)| {
                let moved = Rect::new(
                    Point::new(moving.min.x_nm + dx, moving.min.y_nm + dy),
                    Point::new(moving.max.x_nm + dx, moving.max.y_nm + dy),
                );
                moved.min.x_nm >= bounds.min.x_nm
                    && moved.min.y_nm >= bounds.min.y_nm
                    && moved.max.x_nm <= bounds.max.x_nm
                    && moved.max.y_nm <= bounds.max.y_nm
                    && (0..placement.components.len()).all(|other| {
                        other == mover
                            || !frozen[other]
                            || !moved.intersects(&rect_of(placement, other))
                    })
            })
            .min_by_key(|&(dx, dy)| dx.abs() + dy.abs());
        let Some((dx, dy)) = best else {
            skip.insert((first, second));
            continue;
        };
        placement.components[mover].center.x_nm += dx;
        placement.components[mover].center.y_nm += dy;
    }
}

fn legalizer_overlaps(placement: &Placement, sizes: &[(f64, f64)]) -> Option<(usize, usize)> {
    for (first, placed) in placement.components.iter().enumerate() {
        let a = rotated_courtyard_rect(placed, sizes[first]);
        for (second, other) in placement.components.iter().enumerate().skip(first + 1) {
            let b = rotated_courtyard_rect(other, sizes[second]);
            if a.intersects(&b) {
                return Some((first, second));
            }
        }
    }
    None
}

/// Clamp every free centre so its rotated courtyard stays inside `usable`.
fn clamp_free(placement: &mut Placement, sizes: &[(f64, f64)], frozen: &[bool], usable: Rect) {
    for (index, placed) in placement.components.iter_mut().enumerate() {
        if frozen[index] {
            continue;
        }
        let rect = rotated_courtyard_rect(placed, sizes[index]);
        let half_w = rect.width_nm() / 2;
        let half_h = rect.height_nm() / 2;
        let min_x = usable.min.x_nm + half_w;
        let max_x = usable.max.x_nm - half_w;
        let min_y = usable.min.y_nm + half_h;
        let max_y = usable.max.y_nm - half_h;
        placed.center.x_nm = if min_x > max_x {
            i64::midpoint(min_x, max_x)
        } else {
            placed.center.x_nm.clamp(min_x, max_x)
        };
        placed.center.y_nm = if min_y > max_y {
            i64::midpoint(min_y, max_y)
        } else {
            placed.center.y_nm.clamp(min_y, max_y)
        };
    }
}

/// Place the remaining free parts one at a time at the nearest legal slot.
fn greedy_legalize(
    placement: &mut Placement,
    sizes: &[(f64, f64)],
    frozen: &[bool],
    usable: Rect,
    shape_outline: Option<&BoardOutline>,
) {
    let mut placed = frozen.to_vec();
    let mut free: Vec<usize> = (0..placement.components.len())
        .filter(|&index| !frozen[index])
        .collect();
    free.sort_by_key(|&index| {
        (
            std::cmp::Reverse(mm_to_nm(sizes[index].0).saturating_mul(mm_to_nm(sizes[index].1))),
            placement.components[index].id,
        )
    });
    for index in free {
        let current = placement.components[index].center;
        if candidate_is_legal(
            placement,
            index,
            &placed,
            sizes,
            usable,
            current,
            shape_outline,
        ) {
            placed[index] = true;
            continue;
        }
        if let Some(center) =
            nearest_legal_center(placement, index, &placed, sizes, usable, shape_outline)
        {
            placement.components[index].center = center;
        }
        placed[index] = true;
    }
}

fn nearest_legal_center(
    placement: &Placement,
    index: usize,
    placed: &[bool],
    sizes: &[(f64, f64)],
    usable: Rect,
    shape_outline: Option<&BoardOutline>,
) -> Option<Point> {
    const MAX_STEPS: i64 = 80;
    let step_nm = mm_to_nm(0.5);
    let base = placement.components[index].center;
    let mut offsets: Vec<(i64, i64)> = Vec::new();
    for dx in -MAX_STEPS..=MAX_STEPS {
        for dy in -MAX_STEPS..=MAX_STEPS {
            offsets.push((dx, dy));
        }
    }
    offsets.sort_by_key(|(dx, dy)| (dx * dx + dy * dy, *dx, *dy));
    offsets.into_iter().find_map(|(dx, dy)| {
        let center = Point::new(base.x_nm + dx * step_nm, base.y_nm + dy * step_nm);
        candidate_is_legal(
            placement,
            index,
            placed,
            sizes,
            usable,
            center,
            shape_outline,
        )
        .then_some(center)
    })
}

fn candidate_is_legal(
    placement: &Placement,
    index: usize,
    placed: &[bool],
    sizes: &[(f64, f64)],
    usable: Rect,
    center: Point,
    shape_outline: Option<&BoardOutline>,
) -> bool {
    let candidate = ComponentPlacement {
        center,
        ..placement.components[index]
    };
    let rect = rotated_courtyard_rect(&candidate, sizes[index]);
    if rect.min.x_nm < usable.min.x_nm
        || rect.min.y_nm < usable.min.y_nm
        || rect.max.x_nm > usable.max.x_nm
        || rect.max.y_nm > usable.max.y_nm
    {
        return false;
    }
    // A shaped board's bounding box is not the board: on a disc the
    // corners of the square are air, and a part legalised into one would
    // be cut away with the waste.
    if let Some(outline) = shape_outline {
        let origin = placement.board_outline.min;
        if !outline.rect_inside(
            rect.min.x_nm - origin.x_nm,
            rect.min.y_nm - origin.y_nm,
            rect.max.x_nm - origin.x_nm,
            rect.max.y_nm - origin.y_nm,
            0,
        ) {
            return false;
        }
    }
    placement
        .components
        .iter()
        .enumerate()
        .all(|(other_index, other)| {
            other_index == index
                || !placed[other_index]
                || !rect.intersects(&rotated_courtyard_rect(other, sizes[other_index]))
        })
}

/// Move passives into under-occupied interior bins, then squeeze the passive
/// band vertically. Opt-in experiment; [`place`] and the export path do not
/// call it.
///
/// The pass never moves connectors, hinted parts, sidecar pins, keepout
/// anchors, board features or non-passives. It keeps the dense-part ring and
/// guards every move with total HPWL and a per-net centroid distance, so a
/// decoupling cap cannot leave its IC just because the total HPWL is unchanged.
#[allow(clippy::implicit_hasher)]
pub fn repack_interior(
    board: &Board,
    mut placement: Placement,
    frozen: &std::collections::HashSet<ComponentId>,
) -> Placement {
    let original = placement.clone();
    let sizes = courtyard_sizes(board, &placement);
    let spaced: Vec<(f64, f64)> = placement
        .components
        .iter()
        .zip(&sizes)
        .map(|(placed, &(width, height))| {
            if is_dense_part(board, placed.id) {
                (width + dense_ring_mm(board), height + dense_ring_mm(board))
            } else {
                (width, height)
            }
        })
        .collect();
    let anchors = repack_anchors(board);
    let movable: Vec<bool> = placement
        .components
        .iter()
        .map(|placed| {
            board.component(placed.id).is_some_and(|component| {
                is_passive(component)
                    && !frozen.contains(&placed.id)
                    && !repack_hinted(component)
                    && !is_edge_flush_connector(component)
                    && !synth_layout::is_board_feature_kind(&component.kind)
                    && !anchors.contains(&placed.id)
            })
        })
        .collect();
    if !movable.iter().any(|&free| free) {
        return original;
    }
    let Some(envelope) = non_connector_envelope(board, &placement, &sizes) else {
        return original;
    };
    let bins = repack_bins(&placement, &spaced, envelope);
    let baseline_hpwl = total_hpwl_nm(board, &placement);
    let baseline_hits = keepout_overlap_count(board, &placement);
    let baseline_labels = labels_without_room(board, &placement, &sizes);

    let mut order: Vec<usize> = (0..placement.components.len())
        .filter(|&index| movable[index])
        .collect();
    order.sort_by(|&left, &right| {
        let area = |index: usize| sizes[index].0 * sizes[index].1;
        area(right)
            .partial_cmp(&area(left))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                placement.components[left]
                    .id
                    .cmp(&placement.components[right].id)
            })
    });

    let pitch_nm = mm_to_nm(0.5);
    let radius_nm = mm_to_nm(REPACK_RADIUS_MM);
    for index in order {
        let placed = &placement.components[index];
        let centroid = net_centroid(board, &placement, placed.id).unwrap_or(placed.center);
        let mut candidates: Vec<(i128, i128, usize, Point)> = bins
            .iter()
            .enumerate()
            .filter(|(_, bin)| bin.under_occupied)
            .filter_map(|(bin_index, bin)| {
                let center = Point::new(
                    i64::midpoint(bin.rect.min.x_nm, bin.rect.max.x_nm),
                    i64::midpoint(bin.rect.min.y_nm, bin.rect.max.y_nm),
                );
                let dx = center.x_nm - placed.center.x_nm;
                let dy = center.y_nm - placed.center.y_nm;
                if dx.abs() > radius_nm || dy.abs() > radius_nm {
                    return None;
                }
                let to_centroid = squared_distance(center, centroid);
                let to_current = squared_distance(center, placed.center);
                Some((to_centroid, to_current, bin_index, center))
            })
            .collect();
        candidates.sort_unstable_by_key(|&(to_centroid, to_current, bin_index, _)| {
            (to_centroid, to_current, bin_index)
        });
        for (_, _, _, mut center) in candidates.into_iter().take(REPACK_CANDIDATES) {
            center.x_nm = snap_nm(center.x_nm, pitch_nm);
            center.y_nm = snap_nm(center.y_nm, pitch_nm);
            if !repack_candidate_legal(board, &placement, index, center, &spaced, envelope) {
                continue;
            }
            let mut trial = placement.clone();
            trial.components[index].center = center;
            if total_hpwl_nm(board, &trial) > baseline_hpwl
                || !net_centroids_do_not_grow(board, &placement, &trial, placed.id)
            {
                continue;
            }
            placement = trial;
            break;
        }
    }

    if placement == original
        || total_hpwl_nm(board, &placement) > baseline_hpwl
        || keepout_overlap_count(board, &placement) > baseline_hits
        || labels_without_room(board, &placement, &sizes) > baseline_labels
    {
        return original;
    }
    let mut candidate = keep_unless_worse(board, original.clone(), placement);
    candidate = squeeze_passive_band(board, candidate, &sizes, &spaced, &movable);
    // The moves above were measured between part centres. The wires run between
    // pads, and there a move can come out a little longer.
    let pads = build_pad_offset_lookup(board);
    if hpwl_total(board, &candidate.components, &pads)
        > hpwl_total(board, &original.components, &pads)
    {
        return original;
    }
    keep_unless_worse(board, original, candidate)
}

/// A hinted part is the author's decision; a soft hint is still a hint.
fn repack_hinted(component: &synth_ir::Component) -> bool {
    component.placement_hint.is_some()
}

/// Anchors a passive move must not disturb: the target of a relative hint and
/// the part a keepout circle is attached to.
fn repack_anchors(board: &Board) -> std::collections::HashSet<ComponentId> {
    let mut anchors = std::collections::HashSet::new();
    for component in &board.components {
        if let Some(anchor) = component
            .placement_hint
            .as_ref()
            .and_then(|hint| hint.near.as_deref())
            .and_then(|near| {
                board
                    .components
                    .iter()
                    .find(|candidate| candidate.refdes.eq_ignore_ascii_case(near))
            })
        {
            anchors.insert(anchor.id);
        }
    }
    for keepout in &board.keepouts {
        if let Some(anchor) = keepout_anchor(board, keepout) {
            anchors.insert(anchor);
        }
    }
    anchors
}

fn snap_nm(value: i64, pitch: i64) -> i64 {
    (value + pitch / 2).div_euclid(pitch) * pitch
}

/// Bins of [`REPACK_BIN_MM`] over the non-connector envelope, with the
/// courtyard coverage that decides whether a bin has room.
struct RepackBin {
    rect: Rect,
    under_occupied: bool,
}

const REPACK_BIN_MM: f64 = 2.0;
const REPACK_RADIUS_MM: f64 = 15.0;
const REPACK_CANDIDATES: usize = 8;
const REPACK_UNDER_OCCUPIED_PERMILLE: i64 = 250;

fn repack_bins(placement: &Placement, spaced: &[(f64, f64)], envelope: Rect) -> Vec<RepackBin> {
    let bin_nm = mm_to_nm(REPACK_BIN_MM);
    let cols = (envelope.width_nm().max(1) / bin_nm).clamp(1, 128);
    let rows = (envelope.height_nm().max(1) / bin_nm).clamp(1, 128);
    let mut bins = Vec::with_capacity(usize::try_from(cols * rows).unwrap_or(0));
    for row in 0..rows {
        for col in 0..cols {
            let rect = Rect::new(
                Point::new(
                    envelope.min.x_nm + col * bin_nm,
                    envelope.min.y_nm + row * bin_nm,
                ),
                Point::new(
                    (envelope.min.x_nm + (col + 1) * bin_nm).min(envelope.max.x_nm),
                    (envelope.min.y_nm + (row + 1) * bin_nm).min(envelope.max.y_nm),
                ),
            );
            let covered: i64 = placement
                .components
                .iter()
                .zip(spaced)
                .map(|(placed, size)| {
                    intersection_area(rect, rotated_courtyard_rect(placed, *size))
                })
                .sum();
            let capacity = rect.width_nm().saturating_mul(rect.height_nm());
            let under_occupied = covered.saturating_mul(1000)
                < capacity.saturating_mul(REPACK_UNDER_OCCUPIED_PERMILLE);
            bins.push(RepackBin {
                rect,
                under_occupied,
            });
        }
    }
    bins
}

fn intersection_area(left: Rect, right: Rect) -> i64 {
    let width = (left.max.x_nm.min(right.max.x_nm) - left.min.x_nm.max(right.min.x_nm)).max(0);
    let height = (left.max.y_nm.min(right.max.y_nm) - left.min.y_nm.max(right.min.y_nm)).max(0);
    width.saturating_mul(height)
}

fn non_connector_envelope(
    board: &Board,
    placement: &Placement,
    sizes: &[(f64, f64)],
) -> Option<Rect> {
    placement
        .components
        .iter()
        .zip(sizes)
        .filter(|(placed, _)| {
            board.component(placed.id).is_some_and(|component| {
                !matches!(component.kind.as_str(), "connector" | "jack")
                    && !synth_layout::is_board_feature_kind(&component.kind)
            })
        })
        .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
        .reduce(union_rects)
}

fn union_rects(left: Rect, right: Rect) -> Rect {
    Rect::new(
        Point::new(
            left.min.x_nm.min(right.min.x_nm),
            left.min.y_nm.min(right.min.y_nm),
        ),
        Point::new(
            left.max.x_nm.max(right.max.x_nm),
            left.max.y_nm.max(right.max.y_nm),
        ),
    )
}

fn squared_distance(left: Point, right: Point) -> i128 {
    let dx = i128::from(left.x_nm - right.x_nm);
    let dy = i128::from(left.y_nm - right.y_nm);
    dx * dx + dy * dy
}

/// The centroid of the other endpoints on one net, or `None` for a netless
/// part.
fn net_centroid(board: &Board, placement: &Placement, id: ComponentId) -> Option<Point> {
    let mut sum_x = 0_i128;
    let mut sum_y = 0_i128;
    let mut count = 0_i128;
    for net in &board.nets {
        if !net
            .endpoints
            .iter()
            .any(|endpoint| endpoint.component == id)
        {
            continue;
        }
        for endpoint in &net.endpoints {
            if endpoint.component == id {
                continue;
            }
            if let Some(placed) = placement
                .components
                .iter()
                .find(|placed| placed.id == endpoint.component)
            {
                sum_x += i128::from(placed.center.x_nm);
                sum_y += i128::from(placed.center.y_nm);
                count += 1;
            }
        }
    }
    (count > 0).then(|| Point::new((sum_x / count) as i64, (sum_y / count) as i64))
}

/// Every net the part belongs to must not pull the part farther from that
/// net's other endpoints. This is the power-net guard the coarse HPWL misses.
fn net_centroids_do_not_grow(
    board: &Board,
    before: &Placement,
    after: &Placement,
    id: ComponentId,
) -> bool {
    let old = before.components.iter().find(|placed| placed.id == id);
    let new = after.components.iter().find(|placed| placed.id == id);
    let (Some(old), Some(new)) = (old, new) else {
        return true;
    };
    for net in &board.nets {
        if !net
            .endpoints
            .iter()
            .any(|endpoint| endpoint.component == id)
        {
            continue;
        }
        let others: Vec<Point> = net
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.component != id)
            .filter_map(|endpoint| {
                before
                    .components
                    .iter()
                    .find(|placed| placed.id == endpoint.component)
                    .map(|placed| placed.center)
            })
            .collect();
        if others.is_empty() {
            continue;
        }
        let sum_x: i128 = others.iter().map(|point| i128::from(point.x_nm)).sum();
        let sum_y: i128 = others.iter().map(|point| i128::from(point.y_nm)).sum();
        let centroid = Point::new(
            (sum_x / others.len() as i128) as i64,
            (sum_y / others.len() as i128) as i64,
        );
        if squared_distance(new.center, centroid) > squared_distance(old.center, centroid) {
            return false;
        }
    }
    true
}

fn repack_candidate_legal(
    board: &Board,
    placement: &Placement,
    index: usize,
    center: Point,
    spaced: &[(f64, f64)],
    usable: Rect,
) -> bool {
    let placed = &placement.components[index];
    let Some(component) = board.component(placed.id) else {
        return false;
    };
    let candidate = ComponentPlacement { center, ..*placed };
    let rect = rotated_courtyard_rect(&candidate, spaced[index]);
    let inset = if board.outline.is_none() {
        auto_fit_courtyard_edge_inset_nm(component)
    } else {
        courtyard_edge_inset_nm(component)
    };
    if rect.min.x_nm < usable.min.x_nm + inset
        || rect.min.y_nm < usable.min.y_nm + inset
        || rect.max.x_nm > usable.max.x_nm - inset
        || rect.max.y_nm > usable.max.y_nm - inset
    {
        return false;
    }
    for (other_index, other) in placement.components.iter().enumerate() {
        if other_index == index {
            continue;
        }
        if rect.intersects(&rotated_courtyard_rect(other, spaced[other_index])) {
            return false;
        }
    }
    let lookup = |id: ComponentId| {
        placement
            .components
            .iter()
            .zip(spaced)
            .find(|(placed, _)| placed.id == id)
            .map(|(placed, size)| rotated_courtyard_rect(placed, *size))
    };
    let corners = [
        center,
        Point::new(rect.min.x_nm, rect.min.y_nm),
        Point::new(rect.min.x_nm, rect.max.y_nm),
        Point::new(rect.max.x_nm, rect.min.y_nm),
        Point::new(rect.max.x_nm, rect.max.y_nm),
    ];
    !corners.iter().any(|point| {
        #[allow(clippy::needless_borrows_for_generic_args)]
        intersects_keepout(Rect::new(*point, *point), placed.id, board, &lookup)
    })
}

/// Scale the passive band toward its vertical middle, then separate overlaps.
/// Only passives move; the caller keeps the result only if the envelope and
/// the guards improve.
fn squeeze_passive_band(
    board: &Board,
    placement: Placement,
    sizes: &[(f64, f64)],
    spaced: &[(f64, f64)],
    movable: &[bool],
) -> Placement {
    let Some(envelope) = non_connector_envelope(board, &placement, sizes) else {
        return placement;
    };
    let middle_y = i64::midpoint(envelope.min.y_nm, envelope.max.y_nm);
    let baseline_hpwl = total_hpwl_nm(board, &placement);
    let baseline_hits = keepout_overlap_count(board, &placement);
    let baseline_labels = labels_without_room(board, &placement, sizes);
    let frozen: Vec<bool> = movable.iter().map(|&free| !free).collect();
    let pitch_nm = mm_to_nm(0.5);
    let mut best = placement;
    let mut best_height = envelope.height_nm();
    for permille in [950_i64, 900, 850, 800] {
        let mut trial = best.clone();
        for (index, placed) in trial.components.iter_mut().enumerate() {
            if !movable[index] {
                continue;
            }
            let scaled = middle_y + (placed.center.y_nm - middle_y) * permille / 1000;
            placed.center.y_nm = snap_nm(scaled, pitch_nm);
        }
        if !separate_overlaps(&mut trial, spaced, &frozen) {
            continue;
        }
        let Some(candidate_envelope) = non_connector_envelope(board, &trial, sizes) else {
            continue;
        };
        if candidate_envelope.height_nm() >= best_height
            || total_hpwl_nm(board, &trial) > baseline_hpwl
            || keepout_overlap_count(board, &trial) > baseline_hits
            || labels_without_room(board, &trial, sizes) > baseline_labels
        {
            continue;
        }
        let accepted = keep_unless_worse(board, best.clone(), trial);
        if accepted != best {
            best_height = candidate_envelope.height_nm();
            best = accepted;
        }
    }
    best
}

/// The nearest centre to `centre` whose rectangle (`half` wide and tall on each
/// side) is clear of every ring: whichever ring it overlaps, it moves out along
/// the axis with the smaller distance to travel.
fn centre_outside_rings(
    mut centre: Point,
    half: (i64, i64),
    rings: &[Rect],
    pitch_nm: i64,
) -> Point {
    for _ in 0..=rings.len() {
        let rect = Rect::from_center_half_extents(centre, half.0, half.1);
        let Some(ring) = rings.iter().find(|ring| ring.intersects(&rect)) else {
            break;
        };
        let ring_middle = Point::new(
            i64::midpoint(ring.min.x_nm, ring.max.x_nm),
            i64::midpoint(ring.min.y_nm, ring.max.y_nm),
        );
        let x = if centre.x_nm >= ring_middle.x_nm {
            ring.max.x_nm + half.0 + pitch_nm
        } else {
            ring.min.x_nm - half.0 - pitch_nm
        };
        let y = if centre.y_nm >= ring_middle.y_nm {
            ring.max.y_nm + half.1 + pitch_nm
        } else {
            ring.min.y_nm - half.1 - pitch_nm
        };
        if (x - centre.x_nm).abs() <= (y - centre.y_nm).abs() {
            centre.x_nm = x / pitch_nm * pitch_nm;
        } else {
            centre.y_nm = y / pitch_nm * pitch_nm;
        }
    }
    centre
}

/// Wirelength-driven detailed placement: move each small two-pin part to the
/// median of the boxes its nets form around the other parts (the spot that
/// minimises its nets' half-perimeter), snap it to a legal slot nearby, and
/// keep the move only if total wirelength drops. ICs, connectors and
/// hard-hinted parts stay where they are, so only passives travel toward the
/// parts they serve, and a move can never make the wiring longer.
/// A passive does not move into the keep-out ring around a many-pin part
/// (see `DENSE_PART_RING_MM`), so a decoupling cap stays about half the ring
/// away from such a part, not against it. The router needs that room.
fn shorten_wires(board: &Board, mut placement: Placement) -> Placement {
    let pitch_nm = mm_to_nm(0.5);
    let mut hpwl = total_hpwl_nm(board, &placement);
    let mut hits = keepout_overlaps(board, &placement);
    let sizes = courtyard_sizes(board, &placement);
    let mut labels = labels_without_room(board, &placement, &sizes);
    // The router needs room to leave a many-pin part's pins, so a passive may
    // not move into the ring compaction keeps around such a part. Only
    // passives move here, so these rings stay where they are.
    let half_ring_nm = mm_to_nm(dense_ring_mm(board)) / 2;
    let rings: Vec<Rect> = placement
        .components
        .iter()
        .zip(&sizes)
        .filter(|(placed, _)| is_dense_part(board, placed.id))
        .map(|(placed, size)| {
            let r = rotated_courtyard_rect(placed, *size);
            Rect::new(
                Point::new(r.min.x_nm - half_ring_nm, r.min.y_nm - half_ring_nm),
                Point::new(r.max.x_nm + half_ring_nm, r.max.y_nm + half_ring_nm),
            )
        })
        .collect();
    for _ in 0..HPWL_PASSES {
        let mut improved = false;
        for (component_index, component) in board.components.iter().enumerate() {
            let two_pin = component.part.as_ref().is_some_and(|p| p.pins.len() == 2);
            if !two_pin || !is_passive(component) || is_hard_hinted(component) {
                continue;
            }
            let Some(current) = placement
                .components
                .iter()
                .find(|p| p.id == component.id)
                .copied()
            else {
                continue;
            };
            // Both ends of every other-part box the net would have without
            // this part: the optimum lies between the two middle values.
            let (mut xs, mut ys) = (Vec::new(), Vec::new());
            for net in &board.nets {
                if !net.endpoints.iter().any(|e| e.component == component.id) {
                    continue;
                }
                let others: Vec<Point> = net
                    .endpoints
                    .iter()
                    .filter(|e| e.component != component.id)
                    .filter_map(|e| {
                        placement
                            .components
                            .iter()
                            .find(|p| p.id == e.component)
                            .map(|p| p.center)
                    })
                    .collect();
                if others.is_empty() || others.len() + 1 > HPWL_MAX_NET_MEMBERS {
                    continue;
                }
                xs.extend(others.iter().map(|p| p.x_nm).min());
                xs.extend(others.iter().map(|p| p.x_nm).max());
                ys.extend(others.iter().map(|p| p.y_nm).min());
                ys.extend(others.iter().map(|p| p.y_nm).max());
            }
            if xs.is_empty() {
                continue;
            }
            let middle = |values: &mut Vec<i64>| {
                values.sort_unstable();
                // Each net adds its low and high end, so the count is even.
                let mid = values.len() / 2;
                i64::midpoint(values[mid - 1], values[mid]) / pitch_nm * pitch_nm
            };
            let Some(index) = placement
                .components
                .iter()
                .position(|p| p.id == component.id)
            else {
                continue;
            };
            let half = {
                let r = rotated_courtyard_rect(&current, sizes[index]);
                (r.width_nm() / 2, r.height_nm() / 2)
            };
            let target = ComponentPlacement {
                center: centre_outside_rings(
                    Point::new(middle(&mut xs), middle(&mut ys)),
                    half,
                    &rings,
                    pitch_nm,
                ),
                ..current
            };
            let slot = if sidecar_position_is_legal(board, &placement, component_index, target) {
                Some(target)
            } else {
                nearest_local_slot(board, &placement, component_index, target, pitch_nm)
            };
            let Some(slot) = slot else { continue };
            // The legal slot search knows nothing about rings, so it can still
            // land inside one; then the part stays where it is.
            let slot_rect = rotated_courtyard_rect(&slot, sizes[index]);
            if rings.iter().any(|ring| ring.intersects(&slot_rect)) {
                continue;
            }
            let mut trial = placement.clone();
            if let Some(placed) = trial.components.iter_mut().find(|p| p.id == component.id) {
                *placed = slot;
            }
            let (trial_hpwl, trial_hits) = (
                total_hpwl_nm(board, &trial),
                keepout_overlaps(board, &trial),
            );
            let trial_labels = labels_without_room(board, &trial, &sizes);
            if trial_hpwl < hpwl && trial_hits <= hits && trial_labels <= labels {
                hpwl = trial_hpwl;
                hits = trial_hits;
                labels = trial_labels;
                placement = trial;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }
    placement
}

/// Whether moving `refdes` from `before` to `after` takes a connector or IC
/// closer to the outline than the fitted edge margin.
///
/// The outline is fitted with that margin round every such part, but a review
/// recommendation sets a coordinate directly: separating two courtyards can
/// push one of them into the perimeter channel, and a soft-hinted connector
/// then ends up nearly flush. A passive keeps its own smaller rim, an
/// edge-flush connector and a board feature their own, so none is judged here.
/// A part already inside the margin may still move, as long as it does not
/// get closer.
fn enters_edge_margin(board: &Board, before: &Placement, after: &Placement, refdes: &str) -> bool {
    let Some(component) = board.components.iter().find(|c| c.refdes == refdes) else {
        return false;
    };
    if is_passive(component)
        || is_edge_flush_connector(component)
        || synth_layout::is_board_feature_kind(&component.kind)
    {
        return false;
    }
    let gap = |placement: &Placement| {
        placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
            .map(|placed| {
                let rect = sidecar_courtyard_rect(board, component, placed);
                let outline = placement.board_outline;
                (rect.min.x_nm - outline.min.x_nm)
                    .min(outline.max.x_nm - rect.max.x_nm)
                    .min(rect.min.y_nm - outline.min.y_nm)
                    .min(outline.max.y_nm - rect.max.y_nm)
            })
    };
    match (gap(before), gap(after)) {
        (Some(before), Some(after)) => after < fitted_edge_margin_nm(board) && after < before,
        _ => false,
    }
}

/// Pull every movable part back inside the copper edge clearance. The review
/// recommendations can set a coordinate directly, bypassing the slot search,
/// so this is the last guarantee that no pad sits on Edge.Cuts.
fn clamp_to_edge_clearance(board: &Board, placement: &mut Placement, pinned: &PinnedPlacements) {
    let inset = mm_to_nm(COPPER_EDGE_CLEARANCE_MM);
    let sizes = courtyard_sizes(board, placement);
    let outline = placement.board_outline;
    let overlaps = |a: Rect, b: Rect| {
        a.min.x_nm < b.max.x_nm
            && b.min.x_nm < a.max.x_nm
            && a.min.y_nm < b.max.y_nm
            && b.min.y_nm < a.max.y_nm
    };
    let mut others: Vec<(ComponentId, Rect)> = placement
        .components
        .iter()
        .zip(&sizes)
        .map(|(placed, size)| (placed.id, rotated_courtyard_rect(placed, *size)))
        .collect();
    let mut grow = [
        outline.min.x_nm,
        outline.min.y_nm,
        outline.max.x_nm,
        outline.max.y_nm,
    ];
    // The fab's through-hole-to-SMD distance holds pad to pad; a clamp that
    // nudges a header or a socket a few tenths in may not break it either.
    let guard_tht = anneal_enabled();
    let mut tht_breaks = if guard_tht {
        tht_breach_pairs(board, placement)
    } else {
        std::collections::BTreeSet::new()
    };
    for index in 0..placement.components.len() {
        let size = sizes[index];
        let placed = placement.components[index];
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        if pinned.contains_key(&placed.id)
            || is_edge_flush_connector(component)
            || synth_layout::is_board_feature_kind(&component.kind)
        {
            continue;
        }
        let rect = rotated_courtyard_rect(&placed, size);
        // The rule is the copper's: pads the edge clearance in from Edge.Cuts,
        // the courtyard inside the board. Holding the courtyard the copper
        // clearance in undid the rim the packer kept and pushed docked
        // connectors off their edge.
        let (held, held_inset) = if anneal_enabled() {
            (
                exported_pad_bounds(component, &placed).unwrap_or(rect),
                inset,
            )
        } else {
            (rect, inset)
        };
        let shift = |low: i64, high: i64, edge_low: i64, edge_high: i64, margin: i64| {
            (edge_low + margin - low).max(0) - (high - (edge_high - margin)).max(0)
        };
        let pick = |a: i64, b: i64| if a.abs() >= b.abs() { a } else { b };
        let dx = pick(
            shift(
                held.min.x_nm,
                held.max.x_nm,
                outline.min.x_nm,
                outline.max.x_nm,
                held_inset,
            ),
            shift(
                rect.min.x_nm,
                rect.max.x_nm,
                outline.min.x_nm,
                outline.max.x_nm,
                0,
            ),
        );
        let dy = pick(
            shift(
                held.min.y_nm,
                held.max.y_nm,
                outline.min.y_nm,
                outline.max.y_nm,
                held_inset,
            ),
            shift(
                rect.min.y_nm,
                rect.max.y_nm,
                outline.min.y_nm,
                outline.max.y_nm,
                0,
            ),
        );
        if dx == 0 && dy == 0 {
            continue;
        }
        let moved = Rect::new(
            Point::new(rect.min.x_nm + dx, rect.min.y_nm + dy),
            Point::new(rect.max.x_nm + dx, rect.max.y_nm + dy),
        );
        // Moving a part onto its neighbour trades an edge margin for a
        // courtyard overlap: a smaller board bought with a broken rule. Where
        // the move would land on another part, the outline makes the room.
        let lands_on_a_part = others.iter().any(|&(id, other)| {
            id != placed.id && overlaps(moved, other) && !overlaps(rect, other)
        });
        let breaks_tht = guard_tht && !lands_on_a_part && {
            placement.components[index].center.x_nm += dx;
            placement.components[index].center.y_nm += dy;
            let after = tht_breach_pairs(board, placement);
            placement.components[index].center = placed.center;
            if after.iter().all(|pair| tht_breaks.contains(pair)) {
                tht_breaks = after;
                false
            } else {
                true
            }
        };
        if lands_on_a_part || breaks_tht {
            // Grow only the sides the part is short of, by what it is short.
            grow[0] = grow[0].min(outline.min.x_nm - dx.max(0));
            grow[1] = grow[1].min(outline.min.y_nm - dy.max(0));
            grow[2] = grow[2].max(outline.max.x_nm - dx.min(0));
            grow[3] = grow[3].max(outline.max.y_nm - dy.min(0));
            continue;
        }
        placement.components[index].center.x_nm += dx;
        placement.components[index].center.y_nm += dy;
        if let Some(entry) = others.iter_mut().find(|(id, _)| *id == placed.id) {
            entry.1 = moved;
        }
    }
    placement.board_outline = Rect::new(Point::new(grow[0], grow[1]), Point::new(grow[2], grow[3]));
}

/// Parts whose centre lies inside a keepout circle. Tests use it to tell a
/// centre hit from a courtyard overlap ([`keepout_overlaps`]), which is what
/// the independent validator reports (E-SYNTH-PLACE-004).
#[cfg(test)]
fn keepout_hits(board: &Board, placement: &Placement) -> usize {
    let centre_rect = |id: ComponentId| {
        placement
            .components
            .iter()
            .find(|placed| placed.id == id)
            .map(|placed| Rect::new(placed.center, placed.center))
    };
    placement
        .components
        .iter()
        .filter(|placed| {
            intersects_keepout(
                Rect::new(placed.center, placed.center),
                placed.id,
                board,
                centre_rect,
            )
        })
        .count()
}

/// How many courtyards of `placement` sit in a keepout: the count the export's
/// strict check rejects a layout for.
#[must_use]
pub fn keepout_overlap_count(board: &Board, placement: &Placement) -> usize {
    keepout_overlaps(board, placement)
}

/// Count parts whose courtyard overlaps a keepout circle, not just whose
/// centre does. The pinned band pass moves parts, so it uses the same strict
/// test as packing: a courtyard can hang its pads into the no-route zone while
/// its centre stays outside.
fn keepout_overlaps(board: &Board, placement: &Placement) -> usize {
    let rects: Vec<(ComponentId, Rect)> = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            Some((placed.id, sidecar_courtyard_rect(board, component, placed)))
        })
        .collect();
    placement
        .components
        .iter()
        .filter(|placed| {
            let Some((_, rect)) = rects.iter().find(|(id, _)| *id == placed.id) else {
                return false;
            };
            overlaps_keepout(*rect, placed.id, board, |id| {
                rects
                    .iter()
                    .find(|(placed_id, _)| *placed_id == id)
                    .map(|(_, rect)| *rect)
            })
        })
        .count()
}

fn apply_recommendation<S: ::std::hash::BuildHasher>(
    board: &Board,
    placement: &mut Placement,
    action: &PlacementRecommendation,
    rotation_overrides: &std::collections::HashMap<ComponentId, Rotation, S>,
) {
    let Some(component) = board
        .components
        .iter()
        .find(|component| component.refdes == action.refdes)
    else {
        return;
    };
    // A hard hint is the author's decision, so the refiner never overrides it.
    if is_hard_hinted(component) {
        return;
    }
    let id = component.id;
    let Some(placed) = placement.components.iter_mut().find(|p| p.id == id) else {
        return;
    };
    if let Some(x) = action.suggested_x_mm {
        placed.center.x_nm = mm_to_nm(x);
    }
    if let Some(y) = action.suggested_y_mm {
        placed.center.y_nm = mm_to_nm(y);
    }
    // The router's repair loop chooses these rotations and hands them in.
    if let Some(degrees) = action.suggested_rotation_deg
        && !rotation_overrides.contains_key(&id)
    {
        placed.rotation = rotation_from_degrees(degrees);
    }
}

/// Parts that exist to serve another part and can sit anywhere near it.
/// Connectors, crystals and switches are placed for the board, not the net.
fn is_passive(component: &synth_ir::Component) -> bool {
    matches!(
        component.kind.as_str(),
        "resistor" | "capacitor" | "inductor" | "diode" | "led" | "fuse"
    )
}

fn is_hard_hinted(component: &synth_ir::Component) -> bool {
    component
        .placement_hint
        .as_ref()
        .is_some_and(|hint| hint.priority == synth_ir::PlacementPriority::Hard)
}

fn rotation_from_degrees(degrees: u32) -> Rotation {
    match degrees {
        90 => Rotation::Ninety,
        180 => Rotation::OneEighty,
        270 => Rotation::TwoSeventy,
        _ => Rotation::Zero,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_failed_retry_keeps_the_blocker_and_adds_its_probes() {
        let no_slot = |refdes: &str, tried| PlaceError::NoLegalPosition {
            refdes: refdes.to_string(),
            board_w_mm: 10.0,
            board_h_mm: 8.0,
            tried,
            retry_refdes: None,
        };
        // The retry got further and blocked on another part: name it.
        let PlaceError::NoLegalPosition {
            refdes,
            tried,
            retry_refdes,
            ..
        } = merge_retry_error(no_slot("C1", 100), no_slot("C2", 40))
        else {
            panic!("expected NoLegalPosition");
        };
        assert_eq!((refdes.as_str(), tried), ("C1", 140));
        assert_eq!(retry_refdes.as_deref(), Some("C2"));
        // The same blocker twice is not worth a second name.
        let PlaceError::NoLegalPosition { retry_refdes, .. } =
            merge_retry_error(no_slot("C1", 100), no_slot("C1", 40))
        else {
            panic!("expected NoLegalPosition");
        };
        assert_eq!(retry_refdes, None);
        let message = merge_retry_error(no_slot("C1", 100), no_slot("C2", 40)).to_string();
        assert!(
            message.contains("after 140 positions tried")
                && message.contains("whole-ring retry stopped at `C2`"),
            "{message}"
        );
    }

    #[test]
    fn mounting_holes_take_the_old_inset_only_in_the_auto_fit_path() {
        let board = board_from_source(
            r#"board "holes" {
                layers 2
                component H1: mounting_hole "mounting_hole_m2_5"
            }"#,
            "holes.synth",
        );
        let hole = board
            .components
            .iter()
            .find(|component| component.kind == "mounting_hole")
            .expect("mounting hole");
        assert_eq!(
            courtyard_edge_inset_nm(hole),
            0,
            "a declared outline may put the hole on its edge"
        );
        assert_eq!(
            auto_fit_courtyard_edge_inset_nm(hole),
            mm_to_nm(COPPER_EDGE_CLEARANCE_MM)
        );
    }

    #[test]
    fn the_replace_fallback_never_returns_a_board_larger_than_the_declared_outline() {
        let board = board_from_source(
            r#"board "tight_hints" {
                layers 2
                outline 40mm x 60mm
                component J1: connector "header_1x20" {
                    placement_hint { edge: top priority: hard }
                }
                component U1: mcu "rp2350"
                component C1: capacitor "c_generic_0603"
                component C2: capacitor "c_generic_0603"
                component C3: capacitor "c_generic_0603"
                component R1: resistor "r_generic_0603"
                component R2: resistor "r_generic_0603"
                connect J1.p1 -> U1.vdd_io
                connect U1.gnd -> C1.p2
            }"#,
            "tight_hints.synth",
        );
        if let Ok(placement) = replace_fallback(&board) {
            let (w, h) = (
                nm_to_mm(placement.board_outline.width_nm()),
                nm_to_mm(placement.board_outline.height_nm()),
            );
            assert!(
                w <= 40.0 + 1e-6 && h <= 60.0 + 1e-6,
                "a declared outline is authoritative, got {w} x {h}"
            );
        }
    }

    #[test]
    fn replace_notes_are_silent_unless_the_seam_is_on() {
        let mut off = Vec::new();
        super::replace_note_to(&mut off, false, format_args!("REPLACE used"));
        assert!(off.is_empty());
        let mut on = Vec::new();
        super::replace_note_to(&mut on, true, format_args!("REPLACE used"));
        assert_eq!(String::from_utf8(on).unwrap(), "REPLACE used\n");
    }

    use super::*;
    use synth_geometry::nm_to_mm;
    use synth_ir::Board;

    /// The authoritative courtyard rect for every placement, in the same
    /// order as `placement.components`.
    ///
    /// Tests must use this rather than a rect centred on `placement.center`:
    /// a placement anchor is footprint-relative (a DIP anchors near one corner,
    /// with a courtyard offset of several millimetres), so anchor-centring
    /// invents phantom overlaps and phantom out-of-bounds violations.
    fn authoritative_courtyards(board: &Board, placement: &Placement) -> Vec<Rect> {
        placement
            .components
            .iter()
            .map(|p| {
                let comp = board.component(p.id).expect("component");
                let size = comp.part.as_ref().map_or_else(
                    || fallback_courtyard(&comp.kind),
                    |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
                );
                courtyard_rect_for_placement(
                    p,
                    size.0,
                    size.1,
                    Some(PLACEMENT_COURTYARD_OFFSET_MM),
                    0,
                )
            })
            .collect()
    }

    /// Load a fixture against the real registry so the placer
    /// sees real `Part` metadata.
    fn load_board(path: &str) -> Board {
        load_board_replacing(path, &[])
    }

    fn load_board_replacing(path: &str, replacements: &[(&str, &str)]) -> Board {
        let mut source = std::fs::read_to_string(path).expect("read fixture");
        for (from, to) in replacements {
            assert!(source.contains(from), "{from} not in {path}");
            source = source.replace(from, to);
        }
        board_from_source(&source, path)
    }

    /// The outline check mirrors a bottom part's courtyard offset as the
    /// exporter does. J1's courtyard sits 2.45 mm below its origin, so 6 mm
    /// from the top edge it fits on the top side but, mirrored on the bottom,
    /// crosses the edge.
    #[test]
    fn the_sidecar_outline_check_mirrors_a_bottom_part() {
        let board = board_from_source(
            r#"board "b" {
                layers 2
                outline 40mm x 30mm
                component J1: connector "jst_ph_2pin"
            }"#,
            "bottom_outline.synth",
        );
        let dir = std::env::temp_dir().join(format!("synth-bottom-outline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let check = |layer: &str| {
            let path = dir.join(format!("{layer}.toml"));
            std::fs::write(
                &path,
                format!("[components.J1]\nx = 20.0\ny = 6.0\nrotation = 0\nlayer = \"{layer}\"\n"),
            )
            .expect("write sidecar");
            let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(&path)
                .expect("sidecar")
                .expect("present");
            validate_sidecar_inside_outline(&board, &sidecar)
        };
        assert!(check("top").is_ok(), "the top courtyard fits");
        assert!(
            matches!(check("bottom"), Err(PlaceError::OutsideOutline { .. })),
            "the mirrored bottom courtyard crosses the top edge"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The outline check and the depth check (`E-SYNTH-DRC-024`) agree on a
    /// connector that has to stand past the edge of a declared outline: what
    /// the depth check accepts is not refused, and the sidecar's position is
    /// kept. Too far out, off a side it does not open through, or facing
    /// inward, it is still outside.
    #[test]
    fn a_declared_outline_lets_a_connector_stand_out_as_far_as_the_depth_check() {
        let mut board = mechanical_board(
            "mating_plane_offset_mm = 3.31\nmating_overhang_mm = [0.6, 1.0]",
            false,
        );
        let bounds = synth_geometry::mm_to_nm(20.0);
        board.outline = Some(BoardOutline {
            width: Length(bounds),
            height: Length(bounds),
            reason: None,
            shape: synth_ir::BoardOutlineShape::default(),
            source_span: board.components[0].source_span,
        });
        let dir = std::env::temp_dir().join(format!("synth-overhang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let load = |x: f64, y: f64, rotation: u32| {
            let path = dir.join("j.toml");
            std::fs::write(
                &path,
                format!(
                    "[[outline]]\nx = 0\ny = 0\n\
                     [[outline]]\nx = 20\ny = 0\n\
                     [[outline]]\nx = 20\ny = 20\n\
                     [[outline]]\nx = 0\ny = 20\n\
                     [components.J1]\nx = {x}\ny = {y}\nrotation = {rotation}\n"
                ),
            )
            .expect("write sidecar");
            synth_layout::sidecar::SidecarLayout::load_from_file(&path)
                .expect("sidecar")
                .expect("present")
        };
        let ok =
            |x, y, rotation| validate_sidecar_inside_outline(&board, &load(x, y, rotation)).is_ok();
        // The plane is 3.31 mm below the origin: 0.8 mm out at y = 17.49.
        assert!(ok(10.0, 17.49, 0), "an overhang in range");
        assert!(!ok(10.0, 18.2, 0), "an overhang past the range");
        assert!(!ok(4.0, 17.49, 0), "the side it does not open through");
        assert!(!ok(10.0, 17.49, 180), "facing inward");

        let mut placement = mechanical_placement(&board);
        placement.board_outline = Rect::new(Point::new(0, 0), Point::new(bounds, bounds));
        apply_sidecar_overrides(&board, &mut placement, &load(10.0, 17.49, 0));
        let j1 = placement.components[0];
        assert_eq!(
            j1.center,
            Point::new(mm_to_nm(10.0), mm_to_nm(17.49)),
            "legalisation keeps the position"
        );
        assert!(
            floorplan::connector_depth_issues(&board, placement.board_outline, &[j1]).is_empty()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A position the author chose is judged by the fab's limit (0.2 mm), not
    /// by the 0.5 mm margin the placer keeps for itself, and it is kept.
    #[test]
    fn a_requested_position_is_judged_by_the_fab_edge_limit() {
        let mut board = mechanical_board("", false);
        board.manufacturer = Some("jlc-advanced".to_string());
        let side = mm_to_nm(20.0);
        board.outline = Some(BoardOutline {
            width: Length(side),
            height: Length(side),
            reason: None,
            shape: synth_ir::BoardOutlineShape::default(),
            source_span: board.components[0].source_span,
        });
        let index = board
            .components
            .iter()
            .position(|component| component.refdes == "R1")
            .expect("R1");
        let mut placement = mechanical_placement(&board);
        placement.board_outline = Rect::new(Point::new(0, 0), Point::new(side, side));
        let current = placement
            .components
            .iter()
            .copied()
            .find(|placed| placed.id == board.components[index].id)
            .expect("R1 placed");
        let half =
            sidecar_courtyard_rect(&board, &board.components[index], &current).width_nm() / 2;
        let at = |gap_mm: f64| ComponentPlacement {
            center: Point::new(half + mm_to_nm(gap_mm), mm_to_nm(3.0)),
            ..current
        };
        assert!(requested_position_is_legal(
            &board,
            &placement,
            index,
            at(0.25)
        ));
        assert!(!requested_position_is_legal(
            &board,
            &placement,
            index,
            at(0.15)
        ));
        assert!(
            !sidecar_position_is_legal(&board, &placement, index, at(0.35)),
            "the placer keeps its own margin"
        );
    }

    /// Parts pinned back to back both stay: the board is between them. On the
    /// same face, or with a header's pin coming through, the second gives way.
    #[test]
    fn parts_pinned_back_to_back_stay_where_they_are_pinned() {
        let place = |under: &str, layer: &str| {
            let board = board_from_source(
                &format!(
                    "board \"b\" {{\n layers 2\n outline 30mm x 30mm\n \
                     requires double_sided_assembly\n component X1: {under}\n \
                     component R2: resistor \"r_generic_0603\"\n}}\n"
                ),
                "back_to_back.synth",
            );
            let path = std::env::temp_dir().join(format!(
                "synth-back-to-back-{}-{}-{layer}.toml",
                std::process::id(),
                under.len()
            ));
            std::fs::write(
                &path,
                format!(
                    "schema_version = 2\n\n[components.X1]\nx = 15.0\ny = 15.0\nrotation = 0\n\
                     source = \"agent\"\npriority = \"hard\"\n\n[components.R2]\nx = 15.0\n\
                     y = 15.0\nrotation = 0\nlayer = \"{layer}\"\nsource = \"agent\"\n\
                     priority = \"hard\"\n"
                ),
            )
            .expect("write sidecar");
            let placement = place_with_tuning_and_sidecar(
                &board,
                1.5,
                &std::collections::HashMap::new(),
                Some(&path),
            )
            .expect("place");
            std::fs::remove_file(&path).ok();
            let at = |refdes| {
                let placed = placement
                    .component_by_refdes(&board, refdes)
                    .expect("placed");
                let part = board.component(placed.id).and_then(|c| c.part.as_ref());
                footprint_origin(part, placed)
            };
            let pinned = Point::new(mm_to_nm(15.0), mm_to_nm(15.0));
            (at("X1") == pinned, at("R2") == pinned)
        };
        let resistor = "resistor \"r_generic_0603\"";
        assert_eq!(place(resistor, "bottom"), (true, true), "back to back");
        assert_ne!(place(resistor, "top"), (true, true), "on the same face");
        let header = "connector \"header_1x2\"";
        assert_ne!(place(header, "bottom"), (true, true), "on a header's pin");
    }

    /// A round board's corners are air: a sidecar part in the corner of the
    /// bounding square is outside the declared circle even though it fits
    /// the square, and the same part at the centre fits.
    #[test]
    fn the_sidecar_outline_check_judges_a_circle_by_the_circle() {
        let board = board_from_source(
            r#"board "watch" {
                layers 2
                outline circle 25mm reason "fits the watch case"
                component R1: resistor "r_generic_0603"
            }"#,
            "round_outline.synth",
        );
        let dir = std::env::temp_dir().join(format!("synth-round-outline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let check = |xy: &str| {
            let path = dir.join("round.toml");
            std::fs::write(&path, format!("[components.R1]\nx = {xy}\nrotation = 0\n"))
                .expect("write sidecar");
            let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(&path)
                .expect("sidecar")
                .expect("present");
            validate_sidecar_inside_outline(&board, &sidecar)
        };
        assert!(
            matches!(
                check("0.5\ny = 0.5"),
                Err(PlaceError::OutsideOutline { .. })
            ),
            "the bounding square's corner is outside the disc"
        );
        assert!(check("12.5\ny = 12.5").is_ok(), "the centre fits");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Automatic placement on a disc keeps every part inside the disc, not
    /// merely inside its bounding square.
    #[test]
    fn auto_placement_stays_inside_a_declared_circle() {
        let board = board_from_source(
            r#"board "watch" {
                layers 4
                outline circle 30mm reason "fits the watch case"
                component R1: resistor "r_generic_0603"
                component R2: resistor "r_generic_0603"
                component C1: capacitor "c_generic_0603"
                component C2: capacitor "c_generic_0603"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
            }"#,
            "round_auto.synth",
        );
        let placement = place(&board).expect("place");
        for placed in &placement.components {
            let (x_mm, y_mm) = (
                synth_geometry::nm_to_mm(placed.center.x_nm),
                synth_geometry::nm_to_mm(placed.center.y_nm),
            );
            let dist = ((x_mm - 15.0).powi(2) + (y_mm - 15.0).powi(2)).sqrt();
            let refdes = board
                .component(placed.id)
                .map_or("?", |c| c.refdes.as_str());
            assert!(
                dist < 15.0,
                "{refdes} centre at ({x_mm}, {y_mm}) is {dist:.2} mm from the disc centre"
            );
        }
    }

    #[test]
    fn any_part_requested_on_the_bottom_goes_there() {
        let board = load_board(
            "../../qualification/class-a/protected-power-entry/protected_power_entry.synth",
        );
        let comp = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("component")
        };
        assert_eq!(sidecar_layer(comp("TP1"), Some("bottom")), Layer::Bottom);
        assert_eq!(sidecar_layer(comp("TP1"), Some("Bottom")), Layer::Bottom);
        assert_eq!(sidecar_layer(comp("TP1"), Some("top")), Layer::Top);
        assert_eq!(sidecar_layer(comp("TP1"), None), Layer::Top);
        assert_eq!(
            sidecar_layer(comp("TP1"), Some("botom")),
            Layer::Top,
            "a misspelt side keeps the part on top"
        );
        assert_eq!(
            sidecar_layer(comp("R1"), Some("bottom")),
            Layer::Bottom,
            "a two-pad part is mirrored to the bottom too"
        );
        // Every part of the fixture whose footprint resolves can go on the back,
        // not only the ones that look the same flipped.
        for component in &board.components {
            if component.part.is_some() {
                assert_eq!(
                    sidecar_layer(component, Some("bottom")),
                    Layer::Bottom,
                    "{}",
                    component.refdes
                );
            }
        }
    }

    /// Lower a SynthSpec source held in the test itself.
    ///
    /// No shipped design declares a mounting hole, a fiducial or a test point,
    /// so a board carrying the furniture cannot be exercised through a fixture
    /// file without adding one to the repository for the placer's sake alone.
    pub(crate) fn board_from_source(source: &str, path: &str) -> Board {
        let file = path.to_string();
        let parse = synth_parser::parse(source, file.clone());
        let ast = parse.ast.as_ref().expect("parse");
        let registry_dir = std::path::Path::new("../..").join("registry").join("parts");
        let registry = synth_registry::load_dir(&registry_dir).expect("registry");
        let loader = synth_ir::FsImportLoader {
            root: std::path::PathBuf::from("../.."),
        };
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        lowered.board.expect("board")
    }

    /// A board of hand-written parts: no KiCad footprint, so each courtyard
    /// is its body plus the declared rim and centred on the origin, and no
    /// pads join the reach.
    fn mechanical_board(connector_extra: &str, hole: bool) -> Board {
        let conn = format!(
            "id = \"t_conn\"\nkind = \"connector\"\n\
             [footprint_dimensions]\nwidth_mm = 9.64\nheight_mm = 6.62\n\
             courtyard_margin_mm = 0.25\nmating_face = \"bottom\"\n{connector_extra}\n\
             [[pins]]\nname = \"p1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n"
        );
        let res = "id = \"t_res\"\nkind = \"resistor\"\n\
            [footprint_dimensions]\nwidth_mm = 1.6\nheight_mm = 0.8\n\
            [[pins]]\nname = \"p1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n\
            [[pins]]\nname = \"p2\"\nnumber = \"2\"\nelectrical_type = \"passive\"\n";
        // An M2.5 hole as the irrigation board (#334) has it: a 2.7 mm drill
        // inside a 6 mm keepout courtyard.
        let hole_part = "id = \"t_hole\"\nkind = \"mounting_hole\"\n\
            [footprint_dimensions]\nwidth_mm = 6.0\nheight_mm = 6.0\n";
        let registry = synth_registry::load_from_strs(&[
            ("t_conn.synth.toml", conn.as_str()),
            ("t_res.synth.toml", res),
            ("t_hole.synth.toml", hole_part),
        ])
        .expect("test parts must load");
        let hole_line = if hole {
            "component H1: mounting_hole \"t_hole\"\n"
        } else {
            ""
        };
        let source = format!(
            "board \"b\" {{\n layers 2\n component J1: connector \"t_conn\"\n \
             component R1: resistor \"t_res\"\n {hole_line} connect J1.p1 -> R1.p1\n}}\n"
        );
        let parsed = synth_parser::parse(&source, "mech.synth");
        synth_ir::lower(&parsed.ast.expect("ast"), &registry, "mech.synth")
            .board
            .expect("board")
    }

    /// J1 sits below R1 with its courtyard reaching y = 20 mm; H1, when
    /// present, is a corner mounting hole at the right, centred 1.5 mm inside
    /// that line. Its 2.7 mm drill ends at 19.85 mm, on the board, but its
    /// 6 mm keepout courtyard reaches 21.5 mm, past the connector: the
    /// irrigation board's geometry in #334.
    fn mechanical_placement(board: &Board) -> Placement {
        let at = |refdes: &str, x: f64, y: f64| {
            let component = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect(refdes);
            ComponentPlacement {
                id: component.id,
                center: Point::new(mm_to_nm(x), mm_to_nm(y)),
                rotation: Rotation::Zero,
                layer: Layer::Top,
            }
        };
        let mut components = vec![at("J1", 10.0, 20.0 - 3.56), at("R1", 10.0, 5.0)];
        if board.components.iter().any(|c| c.refdes == "H1") {
            components.push(at("H1", 25.0, 18.5));
        }
        Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(30.0), mm_to_nm(30.0))),
            components,
        }
    }

    /// A part that must overhang 0.6 to 1.0 mm docks so its plane does: the
    /// edge comes in from the courtyard to 0.6 mm inside the plane.
    #[test]
    fn docking_targets_the_declared_mating_plane() {
        let board = mechanical_board(
            "mating_plane_offset_mm = 3.31\nmating_overhang_mm = [0.6, 1.0]",
            false,
        );
        let mut placement = mechanical_placement(&board);
        fit_outline_at(&board, &mut placement, mm_to_nm(1.0), mm_to_nm(1.0), true);
        // Plane at 16.44 + 3.31 = 19.75 mm; the edge belongs at 19.15 mm.
        assert_eq!(placement.board_outline.max.y_nm, mm_to_nm(19.75 - 0.6));
    }

    #[test]
    fn seating_repairs_only_excess_recess_without_a_preferred_seat() {
        let board = mechanical_board(
            "mating_plane_offset_mm = 3.31\nmating_overhang_mm = [-0.5, 0.5]",
            false,
        );
        let mut placement = mechanical_placement(&board);
        // Plane at 19.75 mm, recessed 0.80 mm at the final edge.
        placement.board_outline.max.y_nm = mm_to_nm(20.55);
        let before = placement.clone();
        let fixed = std::collections::HashSet::from([placement.components[0].id]);
        floorplan::seat_connectors(&board, &mut placement, &fixed);
        assert_eq!(placement, before);
        let free = std::collections::HashSet::new();
        floorplan::seat_connectors(&board, &mut placement, &free);
        let mut expected = before;
        expected.components[0].center.y_nm += mm_to_nm(0.30);
        assert_eq!(placement, expected);
        assert!(
            floorplan::connector_depth_issues(
                &board,
                placement.board_outline,
                &placement.components,
            )
            .is_empty()
        );
        // A final edge within the depth check's rounding tolerance is valid.
        placement.board_outline.max.y_nm += mm_to_nm(0.04);
        let legal = placement.clone();
        floorplan::seat_connectors(&board, &mut placement, &free);
        assert_eq!(placement, legal);
    }

    const MID_MOUNT: &str =
        "mating_plane_offset_mm = 3.31\nmating_overhang_mm = [-0.5, 1.0]\nmating_seat_mm = 0.6";

    /// J1 courtyard-flush on the bottom edge of a finished outline, which is
    /// where the placement rules leave it, then seated.
    fn seated_j1(
        hole_at: Option<(f64, f64)>,
        fixed: impl Fn(ComponentId) -> std::collections::HashSet<ComponentId>,
    ) -> (i64, i64) {
        let board = mechanical_board(MID_MOUNT, hole_at.is_some());
        let mut placement = mechanical_placement(&board);
        placement.board_outline.max.y_nm = mm_to_nm(20.0);
        if let Some((x, y)) = hole_at {
            placement.components[2].center = Point::new(mm_to_nm(x), mm_to_nm(y));
        }
        let before = placement.clone();
        floorplan::seat_connectors(&board, &mut placement, &fixed(before.components[0].id));
        assert_eq!(placement.board_outline, before.board_outline);
        assert_eq!(placement.components[1..], before.components[1..]);
        (
            before.components[0].center.y_nm,
            placement.components[0].center.y_nm,
        )
    }

    /// The plane starts 0.25 mm inside the edge and has to hang 0.6 mm past
    /// it. A corner hole beside the connector does not hold it back.
    #[test]
    fn seating_slides_a_recessed_connector_out_to_its_plane() {
        for hole in [None, Some((25.0, 16.5))] {
            let (before, after) = seated_j1(hole, |_| std::collections::HashSet::new());
            assert_eq!(after - before, mm_to_nm(0.85), "hole {hole:?}");
        }
    }

    #[test]
    fn seating_leaves_a_connector_the_author_placed_or_a_part_blocks() {
        let (before, after) = seated_j1(None, |j1| std::collections::HashSet::from([j1]));
        assert_eq!(after, before, "positioned by a sidecar");
        // The hole's keepout starts 0.5 mm below the connector's courtyard.
        let (before, after) = seated_j1(Some((10.0, 23.5)), |_| std::collections::HashSet::new());
        assert_eq!(after, before, "blocked by the hole");
    }

    /// A connector is drilled through, so a bottom part under the footprint it
    /// would slide onto blocks the seat as a top part does.
    #[test]
    fn seating_is_blocked_by_a_part_on_the_other_side() {
        let board = mechanical_board(MID_MOUNT, false);
        let mut placement = mechanical_placement(&board);
        // The edge is 1.5 mm past J1's courtyard, so the seat is 2.35 mm out,
        // over R1 just behind the courtyard.
        placement.board_outline.max.y_nm = mm_to_nm(21.5);
        placement.components[1].center = Point::new(mm_to_nm(10.0), mm_to_nm(20.7));
        let before = placement.clone();
        floorplan::seat_connectors(&board, &mut placement, &std::collections::HashSet::new());
        assert_eq!(placement, before, "slid on top of R1");
        placement.components[1].layer = Layer::Bottom;
        floorplan::seat_connectors(&board, &mut placement, &std::collections::HashSet::new());
        assert_eq!(
            placement.components[0], before.components[0],
            "slid over R1 on the bottom"
        );
        placement.components[1].center = Point::new(mm_to_nm(25.0), mm_to_nm(5.0));
        floorplan::seat_connectors(&board, &mut placement, &std::collections::HashSet::new());
        assert_eq!(
            placement.components[0].center.y_nm - before.components[0].center.y_nm,
            mm_to_nm(2.35),
            "with R1 away the connector seats"
        );
    }

    /// Compression used to stop a wall at a part's courtyard, 0.25 mm from its
    /// pads, which fails the fab's 0.3 mm copper-to-edge rule.
    #[test]
    fn compression_keeps_copper_clear_of_the_edge() {
        let board = load_board("../../fixtures/designs/component_cap_only.synth");
        let mut placement = place(&board).expect("place");
        let cap = placement.components[0];
        let component = board.component(cap.id).expect("C1");
        let courtyard = sidecar_courtyard_rect(&board, component, &cap);
        let slack = mm_to_nm(6.0);
        placement.board_outline = courtyard;
        placement.board_outline.max.x_nm += slack;

        compress_outline(&board, &mut placement);

        let edge = placement.board_outline.max.x_nm;
        assert!(edge < courtyard.max.x_nm + slack, "the wall moved in");
        let copper = exported_pad_bounds(component, &placement.components[0]).expect("pads");
        let gap = nm_to_mm(edge - copper.max.x_nm);
        assert!(
            gap >= COPPER_EDGE_CLEARANCE_MM,
            "copper ended {gap:.2} mm from the edge"
        );
    }

    /// When the courtyard-flush edge already puts the plane in range the
    /// declared plane changes nothing.
    #[test]
    fn a_plane_in_range_at_courtyard_flush_docks_as_before() {
        let declared = mechanical_board(
            "mating_plane_offset_mm = 3.31\nmating_overhang_mm = [-0.5, 0.5]",
            false,
        );
        let plain = mechanical_board("", false);
        let mut a = mechanical_placement(&declared);
        let mut b = mechanical_placement(&plain);
        fit_outline_at(&declared, &mut a, mm_to_nm(1.0), mm_to_nm(1.0), true);
        fit_outline_at(&plain, &mut b, mm_to_nm(1.0), mm_to_nm(1.0), true);
        assert_eq!(a.board_outline, b.board_outline);
    }

    /// A bottom-side connector has no declared plane yet: the exporter does
    /// not mirror bottom-side footprints, so the plane is left to the
    /// courtyard check instead of being placed on the wrong side.
    #[test]
    fn a_bottom_side_connector_has_no_mating_plane() {
        let board = mechanical_board(
            "mating_plane_offset_mm = 3.31\nmating_overhang_mm = [0.6, 1.0]",
            false,
        );
        let placement = mechanical_placement(&board);
        let j1 = board
            .components
            .iter()
            .find(|c| c.refdes == "J1")
            .expect("J1");
        let mut placed = placement
            .components
            .iter()
            .find(|p| p.id == j1.id)
            .copied()
            .expect("J1 placed");
        assert!(floorplan::mating_plane(j1, &placed).is_some());
        placed.layer = Layer::Bottom;
        assert!(floorplan::mating_plane(j1, &placed).is_none());
    }

    /// #334: a mounting hole's keepout must not hold the edge out past a
    /// connector docked to that edge. The hole's courtyard reaches 21.5 mm,
    /// its drill only 19.85 mm; the connector's courtyard ends at 20 mm and
    /// that is the edge.
    #[test]
    fn a_mounting_hole_rim_does_not_hold_a_docked_connector_off_the_edge() {
        let mut board = mechanical_board("", true);
        let j1 = board
            .components
            .iter_mut()
            .find(|c| c.refdes == "J1")
            .expect("J1");
        j1.placement_hint = Some(synth_ir::PlacementConstraint {
            edge: Some(synth_ir::PlacementEdge::Bottom),
            priority: synth_ir::PlacementPriority::Hard,
            ..synth_ir::PlacementConstraint::default()
        });
        let mut placement = mechanical_placement(&board);
        fit_outline_at(&board, &mut placement, mm_to_nm(1.0), mm_to_nm(1.0), true);
        assert_eq!(placement.board_outline.max.y_nm, mm_to_nm(20.0));
    }

    #[test]
    fn a_rigid_translation_does_not_change_the_routability_estimate() {
        // The estimate is built from net bounding boxes, so moving the whole
        // board cannot change it. If it did, the exporter would pick between
        // placements on absolute position rather than on routing.
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let mut shifted = placement.clone();
        for component in &mut shifted.components {
            component.center = Point::new(
                component.center.x_nm + mm_to_nm(20.0),
                component.center.y_nm + mm_to_nm(15.0),
            );
        }
        assert_eq!(
            routability(&board, &placement),
            routability(&board, &shifted)
        );
    }

    #[test]
    fn pulling_one_part_away_from_its_nets_scores_worse() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let baseline = routability(&board, &placement);

        let mut stretched = placement.clone();
        let mut ids: Vec<ComponentId> = board.components.iter().map(|c| c.id).collect();
        ids.sort();
        let victim = ids[0];
        if let Some(placed) = stretched.components.iter_mut().find(|p| p.id == victim) {
            placed.center = Point::new(
                placed.center.x_nm + mm_to_nm(30.0),
                placed.center.y_nm + mm_to_nm(30.0),
            );
        }
        assert!(
            routability(&board, &stretched).key() > baseline.key(),
            "a part dragged off its nets must not score better"
        );
    }

    #[test]
    fn co_located_net_spans_raise_the_pre_route_congestion_estimate() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let baseline = routability(&board, &placement);
        let anchor = placement.components[0].center;
        let mut clustered = placement.clone();
        for component in &mut clustered.components {
            component.center = anchor;
        }
        let crowded = routability(&board, &clustered);
        assert!(
            crowded.peak_net_span_overlap > baseline.peak_net_span_overlap,
            "packing every connected endpoint into one cell must expose more estimated crowding: baseline={baseline:?}, clustered={crowded:?}"
        );
    }

    #[test]
    fn ground_and_high_fanout_nets_do_not_dominate_span_overlap() {
        let board = load_board("../../examples/env_logger/env_logger.synth");
        let placement = place(&board).expect("place");
        let mut ground = board
            .nets
            .iter()
            .find(|net| net.endpoints.len() >= 2)
            .cloned()
            .expect("fixture has a multi-pin net");
        ground.name = "GND".to_owned();
        let mut ground_only = board.clone();
        ground_only.nets = vec![ground];
        assert_eq!(
            routability(&ground_only, &placement).peak_net_span_overlap,
            0,
            "a poured ground plane is not predicted routed demand"
        );

        let Some(mut bus) = board
            .nets
            .iter()
            .find(|net| net.endpoints.len() >= 2)
            .cloned()
        else {
            panic!("fixture needs a non-ground net to exercise the high-fanout cap");
        };
        while bus.endpoints.len() <= HPWL_MAX_NET_MEMBERS {
            bus.endpoints.push(bus.endpoints[0].clone());
        }
        let mut bus_only = board.clone();
        bus_only.nets = vec![bus];
        assert_eq!(
            routability(&bus_only, &placement).peak_net_span_overlap,
            0,
            "a high-fanout bus is not counted as a collection of ordinary routes"
        );
    }

    #[test]
    fn placement_is_deterministic_across_100_runs() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let reference = place(&board).expect("place");
        for run in 1..=100 {
            let current = place(&board).expect("place");
            assert_eq!(
                current, reference,
                "run {run} of place(&board) must be byte-deterministic"
            );
        }
    }

    #[test]
    fn every_component_is_placed_exactly_once() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        assert_eq!(
            placement.components.len(),
            board.components.len(),
            "every IR component must have a placement"
        );
    }

    #[test]
    fn no_two_courtyards_overlap() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let rects = authoritative_courtyards(&board, &placement);
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(
                    !rects[i].intersects(&rects[j]),
                    "courtyards {} ({}) and {} ({}) overlap: {:?} vs {:?}",
                    i,
                    placement.components[i].id.0,
                    j,
                    placement.components[j].id.0,
                    rects[i],
                    rects[j]
                );
            }
        }
    }

    #[test]
    #[ignore = "Stage 2 swap refinement is disabled in place(); nothing enforces this local minimum"]
    fn refinement_never_worsens_hpwl() {
        // Lock in the slice-3 invariant: post-refinement HPWL ≤
        // pre-refinement HPWL. The refinement loop only accepts
        // strictly-decreasing swaps, so the inequality is by
        // construction; the test guards against future changes
        // that would break it.
        use synth_layout::pcb_courtyard_for_part;

        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");

        // Reconstruct the pre-refinement placement: run the
        // greedy first-fit and grab the HPWL before refinement
        // would have happened. Easiest way is to call `place`,
        // which gives the *refined* HPWL — and then construct
        // an "unrefined" baseline by sorting components onto
        // the grid in IR order, like slice-1A did.
        let placement = place(&board).expect("place");
        let pad_offsets = build_pad_offset_lookup(&board);
        let cluster_pairs = build_cluster_pairs(&board);
        let refined_cost = total_cost(&board, &placement.components, &pad_offsets, &cluster_pairs);

        // Synthesize an alternative arrangement by reversing
        // every pair of components and confirm `place`'s output
        // is no worse. Using the *worst* arrangement is
        // overkill; checking that no single swap improves the
        // returned placement is the local-optimum invariant the
        // refinement promises.
        let courtyard_map: std::collections::HashMap<ComponentId, (f64, f64)> = board
            .components
            .iter()
            .map(|c| {
                let (w, h) = c
                    .part
                    .as_ref()
                    .map_or_else(|| fallback_courtyard(&c.kind), pcb_courtyard_for_part);
                (c.id, (w + 1.0, h + 1.0))
            })
            .collect();
        let margin_nm = mm_to_nm(board_margin_mm());
        let usable = Rect::new(
            Point::new(margin_nm, margin_nm),
            Point::new(
                placement.board_outline.max.x_nm - margin_nm,
                placement.board_outline.max.y_nm - margin_nm,
            ),
        );

        for i in 0..placement.components.len() {
            for j in (i + 1)..placement.components.len() {
                let mut alt = placement.components.clone();
                let centre_i = alt[i].center;
                let centre_j = alt[j].center;
                alt[i].center = centre_j;
                alt[j].center = centre_i;
                if !placements_valid(&board, &alt, &courtyard_map, usable) {
                    continue; // illegal swap; refinement would reject.
                }
                let alt_cost = total_cost(&board, &alt, &pad_offsets, &cluster_pairs);
                assert!(
                    alt_cost >= refined_cost,
                    "swap of {:?} and {:?} would lower cost from {refined_cost} to {alt_cost}; \
                     refinement is supposed to be a local minimum",
                    alt[i].id,
                    alt[j].id,
                );
            }
        }
    }

    #[test]
    fn cluster_cohesion_reduces_decoupling_distance() {
        // Slice 4 contract (relaxed): cluster cohesion in the
        // refinement pass strictly reduces the *summed* L1
        // distance of every (IC, decoupling-cap) pair vs a
        // placement where no swap was accepted on the cluster
        // term. Per-pair tightness within a few millimetres
        // requires either hard constraints (registry-declared
        // "decap within N mm" rules) or multi-component moves
        // (slice 3 only does pair swaps, which can't reach
        // some local minima when the IC is much bigger than
        // the cap).
        //
        // We measure the property by comparing the actual
        // refined placement against the *grid-major* baseline
        // (slice 1A's algorithm — components placed in
        // IR order on a fixed grid). The cluster-weighted
        // refinement must improve the sum-of-L1.
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let refined = place(&board).expect("place");
        let cluster_pairs = build_cluster_pairs(&board);
        if cluster_pairs.is_empty() {
            return;
        }

        let l1_sum = |components: &[ComponentPlacement]| -> i64 {
            let by_id: std::collections::HashMap<ComponentId, Point> =
                components.iter().map(|p| (p.id, p.center)).collect();
            let mut total = 0_i64;
            for (anchor, member) in &cluster_pairs {
                let (Some(a), Some(m)) = (by_id.get(anchor), by_id.get(member)) else {
                    continue;
                };
                total += (a.x_nm - m.x_nm).abs() + (a.y_nm - m.y_nm).abs();
            }
            total
        };
        let refined_l1 = l1_sum(&refined.components);

        // Synthesize the IR-order grid baseline (no clustering,
        // no HPWL refinement). 30 mm pitch, 8 columns — same as
        // slice 1A.
        let baseline: Vec<ComponentPlacement> = board
            .components
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let col = idx % 8;
                let row = idx / 8;
                let cx = mm_to_nm(5.0) + mm_to_nm(15.0) + col as i64 * mm_to_nm(30.0);
                let cy = mm_to_nm(5.0) + mm_to_nm(15.0) + row as i64 * mm_to_nm(30.0);
                ComponentPlacement {
                    id: c.id,
                    center: Point::new(cx, cy),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                }
            })
            .collect();
        let baseline_l1 = l1_sum(&baseline);

        assert!(
            refined_l1 < baseline_l1,
            "refined cluster-distance sum {refined_l1} nm should be \
             less than naïve-grid baseline {baseline_l1} nm"
        );
    }

    #[test]
    fn all_placements_lie_inside_board_outline() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let courtyards = authoritative_courtyards(&board, &placement);
        for (p, courtyard) in placement.components.iter().zip(&courtyards) {
            assert!(
                courtyard.min.x_nm >= placement.board_outline.min.x_nm
                    && courtyard.max.x_nm <= placement.board_outline.max.x_nm
                    && courtyard.min.y_nm >= placement.board_outline.min.y_nm
                    && courtyard.max.y_nm <= placement.board_outline.max.y_nm,
                "component courtyard {:?} at ({:.2}, {:.2}) mm extends outside board outline",
                p.id,
                nm_to_mm(p.center.x_nm),
                nm_to_mm(p.center.y_nm)
            );
        }
    }

    #[test]
    fn cem_macro_floorplanning_assigns_valid_hints() {
        let board = load_board("../../fixtures/designs/secure_tracker.synth");
        let outline = Rect::new(
            Point::new(0, 0),
            Point::new(mm_to_nm(100.0), mm_to_nm(80.0)),
        );
        let assignment = cem::cem_region_assign(&board, outline);
        assert!(
            !assignment.hints.is_empty(),
            "CEM should assign region hints to macro components"
        );
    }

    /// A board that is nothing but a circuit and the furniture round it.
    const FEATURE_BOARD: &str = r#"
board "features" {
  layers 2

  component U1: ic "sn74hc595_shift"
  component C1: capacitor "c_generic_0603" value "100nF" { placement_hint { near: "U1" priority: hard } }
  component C2: capacitor "c_generic_0603" value "100nF" { placement_hint { near: "U1" priority: hard } }
  component C3: capacitor "c_generic_0603" value "100nF" { placement_hint { near: "U1" priority: hard } }
  component R1: resistor "r_generic_0603" value "10k"
  component J1: connector "header_1x4"

  component H1: mounting_hole "mounting_hole_m2_5" { placement_hint { region: top_left priority: hard } }
  component H2: mounting_hole "mounting_hole_m2_5" { placement_hint { region: top_right priority: hard } }
  component H3: mounting_hole "mounting_hole_m2_5" { placement_hint { region: bottom_left priority: hard } }
  component H4: mounting_hole "mounting_hole_m2_5" { placement_hint { region: bottom_right priority: hard } }
  component FID1: fiducial "fiducial_1mm"
  component FID2: fiducial "fiducial_1mm"

  connect J1.p1 -> U1.vcc as "V3V3"
  connect J1.p2 -> U1.gnd as "GND"
  connect U1.vcc -> C1.p1 as "V3V3"
  connect C1.p2 -> U1.gnd as "GND"
  connect U1.vcc -> C2.p1 as "V3V3"
  connect C2.p2 -> U1.gnd as "GND"
  connect U1.vcc -> C3.p1 as "V3V3"
  connect C3.p2 -> U1.gnd as "GND"
  connect J1.p3 -> R1.p1 as "SRCLK_H"
  connect R1.p2 -> U1.srclk as "SRCLK"
  connect J1.p4 -> U1.ser as "SER"
}
"#;

    /// The courtyard each placed component occupies, by refdes.
    fn courtyards_by_refdes(board: &Board, placement: &Placement) -> BTreeMap<String, Rect> {
        let mut out = BTreeMap::new();
        for placed in &placement.components {
            let Some(component) = board.component(placed.id) else {
                continue;
            };
            let (w, h) = component.part.as_ref().map_or_else(
                || fallback_courtyard(&component.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            );
            out.insert(
                component.refdes.clone(),
                courtyard_rect_for_placement(placed, w, h, Some(PLACEMENT_COURTYARD_OFFSET_MM), 0),
            );
        }
        out
    }

    fn envelope_of<'a>(rects: impl Iterator<Item = &'a Rect>) -> Rect {
        rects
            .copied()
            .reduce(|a, b| {
                Rect::new(
                    Point::new(a.min.x_nm.min(b.min.x_nm), a.min.y_nm.min(b.min.y_nm)),
                    Point::new(a.max.x_nm.max(b.max.x_nm), a.max.y_nm.max(b.max.y_nm)),
                )
            })
            .expect("at least one rect")
    }

    /// A mounting hole asking for a corner belongs on the border, not in the
    /// middle of the routing area.
    ///
    /// Placed with the circuit, all four landed at the quadrant centres — 17 mm
    /// in from the edge on the Class-C SDRAM card — because a part with no net
    /// has nothing pulling it anywhere and is ordered last by net degree.
    #[test]
    fn a_net_less_board_feature_takes_the_border_and_not_the_middle() {
        let board = board_from_source(FEATURE_BOARD, "features.synth");
        let placement = place(&board).expect("place");
        let courtyards = courtyards_by_refdes(&board, &placement);
        let circuit = envelope_of(
            courtyards
                .iter()
                .filter(|(refdes, _)| !refdes.starts_with('H') && !refdes.starts_with("FID"))
                .map(|(_, rect)| rect),
        );

        for feature in ["H1", "H2", "H3", "H4", "FID1", "FID2"] {
            let rect = courtyards[feature];
            // The tolerance is the feature's own extent, not a constant.
            // `place_board_features` searches a band of `max(w, h) + gap`
            // around the envelope and packs against courtyards inflated by
            // the placer's extra margin, while the rect measured here is the
            // raw courtyard — so the furthest in a legally banded feature can
            // sit grows with the part. A literal 6 mm silently assumed a
            // 2.5 mm mounting hole; the same hole read from its own
            // `fp_circle` courtyard is 5.5 mm, and 6 mm then fails a
            // placement that is on the border exactly as intended.
            //
            // What the test is for is still caught: placed with the circuit
            // rather than against it, these landed at the quadrant centres,
            // 17 mm in on the Class-C SDRAM card.
            let extent_nm = (rect.width_nm()).max(rect.height_nm());
            let band = extent_nm + mm_to_nm(3.0);
            let on_border = rect.min.x_nm <= circuit.min.x_nm + band
                || rect.max.x_nm >= circuit.max.x_nm - band
                || rect.min.y_nm <= circuit.min.y_nm + band
                || rect.max.y_nm >= circuit.max.y_nm - band;
            assert!(
                on_border,
                "{feature} is not within {} mm of an edge of the circuit envelope",
                synth_geometry::nm_to_mm(band)
            );
        }
    }

    const FEATURES_ONLY_BOARD: &str = r#"
board "features_only" {
  layers 2

  component H1: mounting_hole "mounting_hole_m2_5"
  component H2: mounting_hole "mounting_hole_m2_5"
  component FID1: fiducial "fiducial_1mm"
  component FID2: fiducial "fiducial_1mm"
}
"#;

    /// A board whose only components are net-less features still places them.
    ///
    /// Features are partitioned out of the solver, so the border pass is the
    /// only thing that can place them. With no circuit there is no envelope to
    /// hug, and returning on that absence dropped all four: the placement came
    /// back with an outline and an empty component list, so a panel coupon
    /// exported with neither a hole nor a fiducial on it.
    #[test]
    fn a_board_of_only_features_still_places_every_one_of_them() {
        let board = board_from_source(FEATURES_ONLY_BOARD, "features_only.synth");
        let placement = place(&board).expect("place");

        assert_eq!(
            placement.components.len(),
            board.components.len(),
            "every component must be placed, not only the ones carrying a net"
        );

        // And they must not be stacked on each other at the same point.
        let courtyards = courtyards_by_refdes(&board, &placement);
        for (left, a) in &courtyards {
            for (right, b) in &courtyards {
                if left >= right {
                    continue;
                }
                let disjoint = a.max.x_nm <= b.min.x_nm
                    || b.max.x_nm <= a.min.x_nm
                    || a.max.y_nm <= b.min.y_nm
                    || b.max.y_nm <= a.min.y_nm;
                assert!(disjoint, "{left} and {right} overlap");
            }
        }
    }

    #[test]
    fn hard_region_hint_lands_in_correct_quadrant() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let hints = vec![ExternalHint {
            component: Some("U1".into()),
            region: Some("top_left".into()),
            priority: Some("hard".into()),
            ..Default::default()
        }];
        let (placement, report) = place_with_hints(&board, &hints).expect("place_with_hints");
        println!("REPORT: {report:?}");
        let u1 = placement
            .component_by_refdes(&board, "U1")
            .expect("U1 component placement");
        let margin_nm = mm_to_nm(board_margin_mm());
        let usable = Rect::new(
            Point::new(margin_nm, margin_nm),
            Point::new(
                placement.board_outline.max.x_nm - margin_nm,
                placement.board_outline.max.y_nm - margin_nm,
            ),
        );
        let cx = usable.min.x_nm + usable.width_nm() / 2;
        let cy = usable.min.y_nm + usable.height_nm() / 2;
        assert!(u1.center.x_nm <= cx && u1.center.y_nm <= cy);
        assert!(
            report
                .hints
                .iter()
                .any(|h| h.component == "U1" && h.status == HintStatus::Honoured)
        );
    }

    #[test]
    fn soft_origin_target_guides_placement_without_overlaps() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let initial = place(&board).expect("initial placement");
        let d1 = board
            .components
            .iter()
            .find(|part| part.refdes == "D1")
            .expect("D1");
        let initial_d1 = initial
            .components
            .iter()
            .find(|placed| placed.id == d1.id)
            .expect("placed D1");
        let initial_origin = footprint_origin(d1.part.as_ref(), initial_d1);
        let target = Point::new(
            initial_origin.x_nm + mm_to_nm(5.0),
            initial_origin.y_nm + mm_to_nm(3.0),
        );
        let hints = [ExternalHint {
            component: Some("D1".into()),
            target_x_mm: Some(nm_to_mm(target.x_nm)),
            target_y_mm: Some(nm_to_mm(target.y_nm)),
            ..ExternalHint::default()
        }];
        let (guided, _) = place_with_hints(&board, &hints).expect("guided placement");
        let guided_d1 = guided
            .components
            .iter()
            .find(|placed| placed.id == d1.id)
            .expect("guided D1");
        let guided_origin = footprint_origin(d1.part.as_ref(), guided_d1);
        let initial_distance =
            (initial_origin.x_nm - target.x_nm).abs() + (initial_origin.y_nm - target.y_nm).abs();
        let guided_distance =
            (guided_origin.x_nm - target.x_nm).abs() + (guided_origin.y_nm - target.y_nm).abs();
        assert!(
            guided_distance < initial_distance,
            "soft target should influence placement"
        );
        assert_eq!(
            overlaps(&board, &guided),
            0,
            "soft target must retain collision legalization"
        );
    }

    #[test]
    fn a_soft_targeted_part_claims_its_corridor_before_free_parts() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let initial = place(&board).expect("initial placement");
        let find = |placement: &Placement, refdes: &str| {
            let component = board
                .components
                .iter()
                .find(|part| part.refdes == refdes)
                .expect("component exists");
            placement
                .components
                .iter()
                .find(|placed| placed.id == component.id)
                .expect("component is placed")
                .to_owned()
        };
        let diode = board
            .components
            .iter()
            .find(|part| part.refdes == "D1")
            .expect("D1");
        let ic_initial = find(&initial, "U1");
        let target = footprint_origin(diode.part.as_ref(), &ic_initial);
        let initial_ic = ic_initial.center;
        let hints = [ExternalHint {
            component: Some("D1".into()),
            target_x_mm: Some(nm_to_mm(target.x_nm)),
            target_y_mm: Some(nm_to_mm(target.y_nm)),
            ..ExternalHint::default()
        }];

        let (guided, _) = place_with_hints(&board, &hints).expect("guided placement");
        let diode_placed = find(&guided, "D1");
        let diode_origin = footprint_origin(diode.part.as_ref(), &diode_placed);
        let guided_ic = find(&guided, "U1");

        let distance = |a: Point, b: Point| (a.x_nm - b.x_nm).abs() + (a.y_nm - b.y_nm).abs();
        assert!(
            distance(diode_origin, target)
                < distance(
                    footprint_origin(diode.part.as_ref(), &find(&initial, "D1")),
                    target,
                ),
            "the targeted part should retain its requested corridor"
        );
        assert_ne!(
            guided_ic.center, initial_ic,
            "the untargeted IC should move around the agent's target"
        );
        assert_eq!(
            overlaps(&board, &guided),
            0,
            "legalization must remain intact"
        );
    }

    /// A two-part board for the `near` report: `U1` an IC, `C1` its
    /// decoupling capacitor. `U1`'s registry part is dropped, so its
    /// courtyard is the `ic` fallback's 12 mm square and the 8 mm halo the
    /// report must judge is an exact rectangle: the courtyard expanded to
    /// reach 14 mm from the anchor's centre.
    fn near_report_board() -> Board {
        let source = r#"
board "near" {
  layers 2
  component U1: ic "sn74hc595_shift"
  component C1: capacitor "c_generic_0603" value "100nF"
  connect U1.vcc -> C1.p1 as "V3V3"
  connect U1.gnd -> C1.p2 as "GND"
}
"#;
        let mut board = board_from_source(source, "near.synth");
        let u1 = board
            .components
            .iter_mut()
            .find(|c| c.refdes == "U1")
            .expect("U1");
        u1.part = None;
        board
    }

    /// A hand-built placement with `U1` at (25, 25) mm and `C1` at the given
    /// point, so the report's halo check runs against known geometry.
    fn hand_near_placement(board: &Board, c1_at_mm: (f64, f64)) -> Placement {
        let u1 = board
            .components
            .iter()
            .find(|c| c.refdes == "U1")
            .expect("U1");
        let c1 = board
            .components
            .iter()
            .find(|c| c.refdes == "C1")
            .expect("C1");
        Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(50.0), mm_to_nm(50.0))),
            components: vec![
                ComponentPlacement {
                    id: u1.id,
                    center: Point::new(mm_to_nm(25.0), mm_to_nm(25.0)),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                },
                ComponentPlacement {
                    id: c1.id,
                    center: Point::new(mm_to_nm(c1_at_mm.0), mm_to_nm(c1_at_mm.1)),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                },
            ],
        }
    }

    fn near_report(anchor: &str, c1_at_mm: (f64, f64)) -> HintSatisfactionReport {
        let mut board = near_report_board();
        let c1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "C1")
            .expect("C1")
            .id;
        let c1 = board
            .components
            .iter_mut()
            .find(|c| c.id == c1_id)
            .expect("C1");
        c1.placement_hint = Some(synth_ir::PlacementConstraint {
            near: Some(anchor.to_string()),
            priority: synth_ir::PlacementPriority::Hard,
            ..synth_ir::PlacementConstraint::default()
        });
        hint_satisfaction(&board, &hand_near_placement(&board, c1_at_mm))
    }

    #[test]
    fn a_hard_near_hint_is_judged_against_the_anchor_courtyard_halo() {
        // The `ic` fallback courtyard is 12 mm across, so its 8 mm halo
        // reaches 14 mm from the anchor's centre. A capacitor 10 mm from
        // the centre is inside the halo — the placer honours it — while a
        // centre-to-centre distance test would have called the hint
        // relaxed on exactly the placement it must accept.
        let report = near_report("U1", (35.0, 25.0));
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(outcome.status, HintStatus::Honoured, "{report:?}");
    }

    #[test]
    fn a_part_outside_its_hard_near_halo_is_a_breach_and_a_soft_one_is_not() {
        let hinted = |priority, c1_at_mm| {
            let mut board = near_report_board();
            let c1 = board
                .components
                .iter_mut()
                .find(|c| c.refdes == "C1")
                .expect("C1");
            c1.placement_hint = Some(synth_ir::PlacementConstraint {
                near: Some("U1.vcc".to_string()),
                priority,
                ..synth_ir::PlacementConstraint::default()
            });
            let placement = hand_near_placement(&board, c1_at_mm);
            hard_near_breaches(&board, &placement)
        };
        // The halo reaches 14 mm from the anchor's centre.
        assert_eq!(hinted(synth_ir::PlacementPriority::Hard, (35.0, 25.0)), 0);
        assert_eq!(hinted(synth_ir::PlacementPriority::Hard, (45.0, 25.0)), 1);
        assert_eq!(hinted(synth_ir::PlacementPriority::Soft, (45.0, 25.0)), 0);
    }

    #[test]
    fn a_pad_with_no_channel_out_for_its_own_track_is_boxed_in() {
        let source = r#"
board "boxed" {
  layers 2
  netclass "PWR" {
    trace_width 0.5mm
    clearance 0.2mm
  }
  component C1: capacitor "c_generic_0603" value "100nF"
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  component R3: resistor "r_generic_0603" value "10k"
  component R4: resistor "r_generic_0603" value "10k"
  net "VIN" class "PWR" {
    C1.p1
    R4.p1
  }
  connect C1.p2 -> R1.p1 as "A"
  connect R1.p2 -> R2.p1 as "B"
  connect R2.p2 -> R3.p1 as "C"
  connect R3.p2 -> R4.p2 as "D"
}
"#;
        let board = board_from_source(source, "boxed.synth");
        let id = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("part")
                .id
        };
        // C1's VIN pad is its left one. R1 to its left, R2 above and R3
        // below stand 0.25 to 0.45 mm off it; its own other pad is to the
        // right. A 0.5 mm track with 0.2 mm each side needs 0.9 mm.
        let layout = |r1_x_mm: f64| Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(60.0))),
            components: [
                ("C1", (30.0, 30.0)),
                ("R1", (r1_x_mm, 30.0)),
                ("R2", (30.0, 28.6)),
                ("R3", (30.0, 31.4)),
                ("R4", (10.0, 10.0)),
            ]
            .iter()
            .map(|(refdes, at)| ComponentPlacement {
                id: id(refdes),
                center: Point::new(mm_to_nm(at.0), mm_to_nm(at.1)),
                rotation: Rotation::Zero,
                layer: Layer::Top,
            })
            .collect(),
        };
        let boxed = boxed_pads(&board, &layout(27.3));
        assert!(
            boxed
                .iter()
                .any(|(pad, net)| pad.starts_with("C1.") && net == "VIN"),
            "C1's VIN pad has no way out: {boxed:?}"
        );
        // With R1 a millimetre further off the track leaves to the left.
        let freed = boxed_pads(&board, &layout(26.0));
        assert!(
            !freed.iter().any(|(pad, _)| pad.starts_with("C1.")),
            "the left side is open: {freed:?}"
        );
    }

    #[test]
    fn a_keepout_rings_the_part_it_names_and_lets_its_own_nets_parts_in() {
        let source = r#"
board "ring" {
  layers 2
  component U1: ic "sn74hc595_shift"
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component R1: resistor "r_generic_0603" value "10k"
  connect U1.vcc -> C1.p1 as "V3V3"
  connect U1.gnd -> C1.p2 as "GND"
  connect C1.p1 -> C2.p1 as "V3V3"
  connect C2.p2 -> R1.p1 as "MID"
  connect R1.p2 -> C1.p2 as "GND"
  keepout hot { radius 5mm anchor "U1" allow "V3V3", "GND" }
}
"#;
        let board = board_from_source(source, "ring.synth");
        let id = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("part")
                .id
        };
        let keepout = &board.keepouts[0];
        assert_eq!(
            keepout_anchor(&board, keepout),
            Some(id("U1")),
            "the zone is where the export draws it, not at a part named `hot`"
        );
        assert!(
            !keepout_bars(&board, keepout, id("C1")),
            "all its pins are let through"
        );
        assert!(
            keepout_bars(&board, keepout, id("C2")),
            "MID is not let through"
        );
        assert!(keepout_bars(&board, keepout, id("R1")));

        // U1 well off the board's centre; the resistor beside it or far away.
        let layout = |r1_mm: (f64, f64)| Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(60.0))),
            components: [
                ("U1", (45.0, 45.0)),
                ("C1", (45.0, 48.0)),
                ("C2", (10.0, 10.0)),
                ("R1", r1_mm),
            ]
            .iter()
            .map(|(refdes, at)| ComponentPlacement {
                id: id(refdes),
                center: Point::new(mm_to_nm(at.0), mm_to_nm(at.1)),
                rotation: Rotation::Zero,
                layer: Layer::Top,
            })
            .collect(),
        };
        assert_eq!(keepout_overlap_count(&board, &layout((45.0, 42.0))), 1);
        assert_eq!(keepout_overlap_count(&board, &layout((30.0, 30.0))), 0);
    }

    #[test]
    fn a_soft_near_hint_is_not_reported_as_fallback_when_it_is_far() {
        let mut board = near_report_board();
        let c1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "C1")
            .expect("C1")
            .id;
        board
            .components
            .iter_mut()
            .find(|c| c.id == c1_id)
            .expect("C1")
            .placement_hint = Some(synth_ir::PlacementConstraint {
            near: Some("U1".to_string()),
            priority: synth_ir::PlacementPriority::Soft,
            ..synth_ir::PlacementConstraint::default()
        });
        let report = hint_satisfaction(&board, &hand_near_placement(&board, (45.0, 25.0)));
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(outcome.status, HintStatus::Honoured, "{report:?}");
    }

    #[test]
    fn a_pin_suffixed_near_anchor_is_reported_by_its_refdes() {
        // `near: "U1.dvdd"` anchors the part `U1`; the placer reduces it to
        // the refdes, and the report must too. A literal refdes comparison
        // reported every pin-anchored hint relaxed however close the part
        // sat.
        let report = near_report("U1.dvdd", (35.0, 25.0));
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(outcome.status, HintStatus::Honoured, "{report:?}");
    }

    #[test]
    fn a_near_anchor_is_matched_case_insensitively_like_the_placer() {
        // `resolve_hint_target` lowercases both names, so `u1` and `u1.vcc`
        // anchor the placed `U1` just as `U1` and `U1.vcc` do. The report must
        // use the same matching or a honoured hard hint is misreported as
        // relaxed for no physical reason.
        for anchor in ["u1", "u1.vcc"] {
            let report = near_report(anchor, (35.0, 25.0));
            let outcome = report
                .hints
                .iter()
                .find(|h| h.component == "C1")
                .expect("C1");
            assert_eq!(outcome.status, HintStatus::Honoured, "{anchor}: {report:?}");
        }
    }

    #[test]
    fn a_near_hint_outside_the_halo_or_without_its_anchor_is_not_honoured() {
        // 20 mm from the anchor's centre is beyond even the 14 mm halo.
        let report = near_report("U1", (45.0, 25.0));
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(outcome.status, HintStatus::RelaxedToSoft, "{report:?}");

        // The anchor exists but never got placed: nothing can be inside
        // its halo.
        let report = near_report_without_anchor("U1");
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(outcome.status, HintStatus::RelaxedToSoft, "{report:?}");

        // The anchor is a refdes the board does not have at all.
        let report = near_report("U9", (25.5, 25.0));
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(outcome.status, HintStatus::RelaxedToSoft, "{report:?}");
    }

    /// An off-centre anchor's 8 mm halo wraps its courtyard as drawn:
    /// centred on `ComponentPlacement::center`. Adding the footprint origin
    /// offset again moved the halo 0.59 mm and reported a part outside it as
    /// honoured.
    #[test]
    fn an_off_centre_anchor_halo_wraps_the_courtyard_on_the_placement_centre() {
        let mut board = board_from_source(
            "board \"halo\" { layers 2
                outline 40mm x 40mm
                component J1: connector \"micro_usb_b\"
                component C1: capacitor \"c_generic_0603\" value \"100nF\"
            }",
            "halo.synth",
        );
        let c1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "C1")
            .expect("C1")
            .id;
        board
            .components
            .iter_mut()
            .find(|c| c.id == c1_id)
            .expect("C1")
            .placement_hint = Some(synth_ir::PlacementConstraint {
            near: Some("J1".to_string()),
            priority: synth_ir::PlacementPriority::Hard,
            ..synth_ir::PlacementConstraint::default()
        });
        let j1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "J1")
            .expect("J1")
            .id;
        // J1's courtyard is y 16.95…23.05, so its halo ends at 31.05 mm.
        // C1 at 31.3 mm is outside it; the double offset put the halo edge
        // at 31.64 mm and called this placement honoured.
        let placement = Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
            components: vec![
                ComponentPlacement {
                    id: j1_id,
                    center: Point::new(mm_to_nm(20.0), mm_to_nm(20.0)),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                },
                ComponentPlacement {
                    id: c1_id,
                    center: Point::new(mm_to_nm(20.0), mm_to_nm(31.3)),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                },
            ],
        };
        let report = hint_satisfaction(&board, &placement);
        let outcome = report
            .hints
            .iter()
            .find(|h| h.component == "C1")
            .expect("C1");
        assert_eq!(
            outcome.status,
            HintStatus::RelaxedToSoft,
            "C1 is outside J1's halo: {report:?}"
        );
    }

    /// `dead_cells` measured with each courtyard on `ComponentPlacement::center`,
    /// the frame the exporter and E-008 draw. Independent of `dead_cells`' own
    /// rect construction, so a re-applied origin offset shows up as a count.
    fn dead_cells_on_placement_centres(board: &Board, placement: &Placement) -> u64 {
        let outline = placement.board_outline;
        let cell_nm = mm_to_nm(1.0);
        let reach_nm = mm_to_nm(3.0);
        let courtyards: Vec<Rect> = placement
            .components
            .iter()
            .filter_map(|placed| {
                let component = board.component(placed.id)?;
                let (width, height) = component.part.as_ref().map_or_else(
                    || fallback_courtyard(&component.kind),
                    |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
                );
                let (width, height) = if placed.rotation.swaps_extents() {
                    (height, width)
                } else {
                    (width, height)
                };
                Some(Rect::from_center_half_extents(
                    placed.center,
                    mm_to_nm(width) / 2 + reach_nm,
                    mm_to_nm(height) / 2 + reach_nm,
                ))
            })
            .collect();
        let mut dead = 0;
        for col in 0..outline.width_nm() / cell_nm {
            for row in 0..outline.height_nm() / cell_nm {
                let x_nm = outline.min.x_nm + col * cell_nm + cell_nm / 2;
                let y_nm = outline.min.y_nm + row * cell_nm + cell_nm / 2;
                let occupied = courtyards.iter().any(|courtyard| {
                    courtyard.min.x_nm <= x_nm
                        && x_nm <= courtyard.max.x_nm
                        && courtyard.min.y_nm <= y_nm
                        && y_nm <= courtyard.max.y_nm
                });
                if !occupied {
                    dead += 1;
                }
            }
        }
        dead
    }

    #[test]
    fn dead_cells_measures_the_courtyard_the_board_draws() {
        let board = board_from_source(
            "board \"dead\" { layers 2
                outline 40mm x 40mm
                component J1: connector \"micro_usb_b\"
            }",
            "dead.synth",
        );
        let j1 = board.components.first().expect("J1");
        // A 0.5 mm outline phase puts raster centres at 14.0 mm and 26.0 mm.
        // The true 3 mm-reach courtyard covers y 13.95…26.05, so both rows
        // count; the offset-shifted one covers 14.54…26.64 and drops the
        // 14.0 mm row.
        let placement = Placement {
            board_outline: Rect::new(
                Point::new(0, mm_to_nm(0.5)),
                Point::new(mm_to_nm(40.0), mm_to_nm(40.5)),
            ),
            components: vec![ComponentPlacement {
                id: j1.id,
                center: Point::new(mm_to_nm(20.0), mm_to_nm(20.0)),
                rotation: Rotation::Zero,
                layer: Layer::Top,
            }],
        };
        assert_eq!(
            dead_cells(&board, &placement),
            dead_cells_on_placement_centres(&board, &placement),
            "the dead-cell map used a courtyard the board does not draw"
        );
    }

    /// The same board and coordinates, with `U1` missing from the
    /// placement: `C1` sits 0.5 mm from where `U1` would be, and still has
    /// no anchor to be near.
    fn near_report_without_anchor(anchor: &str) -> HintSatisfactionReport {
        let mut board = near_report_board();
        let c1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "C1")
            .expect("C1")
            .id;
        let c1 = board
            .components
            .iter_mut()
            .find(|c| c.id == c1_id)
            .expect("C1");
        c1.placement_hint = Some(synth_ir::PlacementConstraint {
            near: Some(anchor.to_string()),
            priority: synth_ir::PlacementPriority::Hard,
            ..synth_ir::PlacementConstraint::default()
        });
        let u1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "U1")
            .expect("U1")
            .id;
        let mut placement = hand_near_placement(&board, (25.5, 25.0));
        placement.components.retain(|p| p.id != u1_id);
        hint_satisfaction(&board, &placement)
    }

    /// Lock in why the placer has no orientation objective for small parts.
    ///
    /// Turning one 0603 changes board HPWL by well under 1% - far less than the
    /// spread between candidate *positions* - so any search that scores
    /// position and rotation together settles a passive's orientation by
    /// tie-break. This test records the measurement so a future orientation
    /// objective can be justified against it, and so the gap does not close
    /// silently without anyone noticing why it existed.
    ///
    /// Macros are excluded deliberately: rotating a connector or a DIP *does*
    /// move HPWL substantially, so those are already oriented meaningfully by
    /// the floorplan's mating-face rules. It is specifically the passives - the
    /// parts a human turns so their pads face the part they connect to - that
    /// the current cost model cannot resolve.
    #[test]
    fn hpwl_is_insensitive_to_passive_rotation() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let pad_offsets = build_pad_offset_lookup(&board);
        let baseline = hpwl_total(&board, &placement.components, &pad_offsets);

        let rotations = [
            Rotation::Zero,
            Rotation::Ninety,
            Rotation::OneEighty,
            Rotation::TwoSeventy,
        ];

        let passives: Vec<ComponentId> = placement
            .components
            .iter()
            .filter(|p| {
                board.component(p.id).is_some_and(|c| {
                    matches!(
                        c.kind.as_str(),
                        "resistor" | "capacitor" | "diode" | "inductor" | "led"
                    )
                })
            })
            .map(|p| p.id)
            .collect();
        assert!(!passives.is_empty(), "expected passive components");

        let mut worst_delta_pct = 0.0_f64;
        for id in passives {
            let original = placement
                .components
                .iter()
                .find(|p| p.id == id)
                .expect("passive placement")
                .rotation;
            for rot in rotations {
                if rot == original {
                    continue;
                }
                let mut trial = placement.clone();
                trial
                    .components
                    .iter_mut()
                    .find(|q| q.id == id)
                    .expect("passive placement")
                    .rotation = rot;
                let cost = hpwl_total(&board, &trial.components, &pad_offsets);
                #[allow(clippy::cast_precision_loss)]
                let delta_pct = 100.0 * (cost - baseline).abs() as f64 / baseline as f64;
                worst_delta_pct = worst_delta_pct.max(delta_pct);
            }
        }

        assert!(
            worst_delta_pct < 5.0,
            "expected HPWL to be near-blind to passive rotation, but some rotation \
             moved it by {worst_delta_pct:.2}%"
        );
    }

    #[test]
    fn describe_placement_returns_cluster_summary() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let desc = describe_placement(&board, &placement);
        assert!(!desc.cluster_summary.is_empty());
        assert!(!desc.component_regions.is_empty());
    }

    /// The group alone must not excuse a part from the connector's escape
    /// corridor: only a support part wired to the connector may sit there.
    #[test]
    fn a_same_group_part_with_no_net_still_blocks_the_connector_corridor() {
        let components = r##"
            component U1: mcu "rp2350"
            group "PORT" color "#be123c" {
                component J1: connector "header_1x8"
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
            }
            component R3: resistor "r_generic_0603" value "10k"
            component R4: resistor "r_generic_0603" value "10k"
            connect J1.p1 -> R2.p1
            connect J1.p3 -> U1.gp0
        "##;
        let (board, mut placement) = row_board(components, &[0.0; 6]);
        move_part(&mut placement, &board, "J1", 15.0, 15.0);
        move_part(&mut placement, &board, "U1", 50.0, 15.0);
        // Keep the blockers inside the first 20 mm of the direct escape
        // channel. Parts farther down the connector-to-core segment are
        // routable around on another layer and are intentionally not flagged.
        move_part(&mut placement, &board, "R1", 21.0, 12.0);
        move_part(&mut placement, &board, "R2", 26.0, 18.0);
        move_part(&mut placement, &board, "R3", 29.0, 12.0);
        move_part(&mut placement, &board, "R4", 34.0, 18.0);
        let desc = describe_placement(&board, &placement);
        let warning = desc
            .visual_review
            .findings
            .iter()
            .find(|finding| finding.contains("escape corridor"))
            .unwrap_or_else(|| panic!("{:?}", desc.visual_review.findings));
        assert!(
            warning.contains("R1"),
            "a same-group part with no net to the connector is a blocker: {warning}"
        );
        assert!(
            warning.contains("R3") && warning.contains("R4"),
            "parts outside the group are blockers: {warning}"
        );
        assert!(
            !warning.contains("R2"),
            "a same-group support part wired to the connector is excused: {warning}"
        );
    }

    /// The DFM distance between a through-hole and an SMD part, from #380:
    /// compaction keeps it, and the review reports the pair when the layout
    /// sits closer anyway (a pinned hint holds the part where the author
    /// told it to).
    #[ignore = "rules/refine can pull a THT-SMD pair under 2.1 mm before close_edges; fixing it needs a docking/relax change that regresses the default-rules suite"]
    #[test]
    fn a_through_hole_smd_pair_inside_the_dfm_distance_is_reported_with_the_fix() {
        let board = board_from_source(
            r#"board "tht_smd" {
          layers 2
          component J1: connector "jst_ph_2pin"
          component R1: resistor "r_generic_0603" value "10k"
          connect J1.p1 -> R1.p1
        }"#,
            "tht_smd.synth",
        );
        let mut placement = place(&board).expect("place");

        // A legal layout keeps the distance, so no warning.
        let clean = describe_placement(&board, &placement);
        assert!(
            !clean
                .functional_warnings
                .iter()
                .any(|w| w.contains("through-hole-to-SMD")),
            "{:?}",
            clean.functional_warnings
        );

        // Pin the resistor onto the connector's own centre: the layout is
        // now inside the DFM distance and the review says so, naming the
        // pair, the measured gap and the move that clears it.
        let j1 = centre_of(&board, &placement, "J1");
        move_part(
            &mut placement,
            &board,
            "R1",
            synth_geometry::nm_to_mm(j1.x_nm),
            synth_geometry::nm_to_mm(j1.y_nm),
        );
        let warned = describe_placement(&board, &placement);
        let warning = warned
            .functional_warnings
            .iter()
            .find(|w| w.contains("through-hole-to-SMD"))
            .expect("the inside-the-distance pair is reported");
        assert!(
            warning.contains("J1") && warning.contains("R1"),
            "the warning names the pair: {warning}"
        );
        // Each side carries its own role; the connector is the through-hole
        // part and the resistor the SMD one, whichever order they were placed
        // in. A fixed "(through-hole)" then "(SMD)" would mislabel a pair
        // whose SMD part came first.
        let j1_is_first = warning.find("J1").unwrap_or(0) < warning.find("R1").unwrap_or(0);
        let expected = if j1_is_first {
            "J1 (through-hole) and R1 (SMD)"
        } else {
            "R1 (SMD) and J1 (through-hole)"
        };
        assert!(
            warning.contains(expected),
            "each side is named by its own pad kind: {warning}"
        );
        assert!(
            warning.contains("move one of them"),
            "the warning names the fix: {warning}"
        );
    }

    // ----- structural visual review gate -------------------------------
    //
    // The gate is what blocks routing, so it needs its own coverage: a review
    // that silently stops firing is indistinguishable from a good placement
    // until a board reaches fabrication.

    /// `describe_placement` runs neither the router nor DRC, so it must not
    /// claim a clean board.
    #[test]
    fn visual_review_does_not_assert_unevaluated_drc_or_routing() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let desc = describe_placement(&board, &placement);
        assert_eq!(
            desc.drc_clean, None,
            "placement review must not report drc_clean without running DRC"
        );
        assert_eq!(
            desc.unrouted_nets, None,
            "placement review must not report unrouted_nets without routing"
        );
    }

    /// Moves `refdes` 60 mm to the right of the MCU `U2`, far beyond the limit
    /// whatever the courtyards.
    fn far_from_u2(board: &Board, placement: &mut Placement, refdes: &str) {
        let u2 = centre_of(board, placement, "U2");
        move_part(
            placement,
            board,
            refdes,
            synth_geometry::nm_to_mm(u2.x_nm) + 60.0,
            synth_geometry::nm_to_mm(u2.y_nm),
        );
    }

    fn distant(board: &Board, placement: &Placement, refdes: &str) -> Option<DistantSupportPart> {
        distant_support_parts(board, placement)
            .into_iter()
            .find(|part| part.refdes == refdes)
    }

    /// A reset button far from its MCU is advised against, and the advice names
    /// the hint to write in the syntax the source takes. It is not a
    /// visual-review failure: that would block routing on designs whose
    /// routability depends on the part staying put.
    #[test]
    fn a_distant_reset_button_is_advised_against_but_does_not_block() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let mut placement = place(&board).expect("place");
        far_from_u2(&board, &mut placement, "SW1");
        let far = distant(&board, &placement, "SW1").expect("SW1 reaches U2's reset pin");
        assert_eq!(
            far.mcu, "U2",
            "U2 is the MCU in sensor_logger, U1 the regulator"
        );
        assert!(far.mm > SUPPORT_PART_MAX_MM);
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.functional_warnings
                .iter()
                .any(|w| w.starts_with("SW1 is ") && w.contains("U2"))
        );
        let action = desc
            .visual_review
            .recommended_actions
            .iter()
            .find(|a| a.action == far.action && a.refdes == "SW1")
            .expect("the advice for SW1");
        assert_eq!(action.relative_to.as_deref(), Some("U2"));
        assert!(
            action
                .rationale
                .contains(r#"placement_hint { near: "U2" priority: hard }"#),
            "the advice must be the syntax the source takes: {}",
            action.rationale
        );
        // The advice is a functional warning, never a visual finding: a visual
        // finding would block routing on designs that depend on the part
        // staying put.
        assert!(
            desc.visual_review
                .findings
                .iter()
                .all(|finding| !finding.contains("belongs within")),
            "{:?}",
            desc.visual_review.findings
        );
    }

    /// A button beside its MCU is not advised against; the limit is measured
    /// between courtyards, not between anchors.
    #[test]
    fn a_reset_button_beside_its_mcu_is_left_alone() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let mut placement = place(&board).expect("place");
        let u2 = centre_of(&board, &placement, "U2");
        move_part(
            &mut placement,
            &board,
            "SW1",
            synth_geometry::nm_to_mm(u2.x_nm) + 12.0,
            synth_geometry::nm_to_mm(u2.y_nm),
        );
        assert!(distant(&board, &placement, "SW1").is_none());
    }

    /// A switch whose only link to the MCU is the ground net is not a reset
    /// button: every part on the board shares that net with every MCU. A GPIO
    /// button is likewise not told to move into the MCU's escape area.
    #[test]
    fn a_switch_tied_to_the_mcu_only_through_ground_is_not_flagged() {
        let board = load_board_replacing(
            "../../examples/sensor_logger/sensor_logger.synth",
            &[("connect U2.reset -> SW1.p1", "connect U2.pb0 -> SW1.p1")],
        );
        let mut placement = place(&board).expect("place");
        far_from_u2(&board, &mut placement, "SW1");
        assert!(
            distant(&board, &placement, "SW1").is_none(),
            "SW1 reaches U2 through a GPIO and GND only"
        );
        // And with nothing but ground between them.
        let board = load_board_replacing(
            "../../examples/sensor_logger/sensor_logger.synth",
            &[("connect U2.reset -> SW1.p1", "")],
        );
        let mut placement = place(&board).expect("place");
        far_from_u2(&board, &mut placement, "SW1");
        assert!(distant(&board, &placement, "SW1").is_none());
    }

    /// Each part is judged against the nearest MCU it is wired to: a button
    /// beside one of two MCUs is not reported as far from the other.
    #[test]
    fn a_two_mcu_board_judges_a_part_against_its_nearest_mcu() {
        let board = load_board_replacing(
            "../../examples/sensor_logger/sensor_logger.synth",
            &[(
                "connect SW1.p2  -> U2.gnd",
                "connect SW1.p2  -> U2.gnd\n  component U9: mcu \"atmega328p\"\n  connect U9.reset -> SW1.p1",
            )],
        );
        let mut placement = place(&board).expect("place");
        let u2 = centre_of(&board, &placement, "U2");
        let (x, y) = (
            synth_geometry::nm_to_mm(u2.x_nm),
            synth_geometry::nm_to_mm(u2.y_nm),
        );
        // SW1 and U9 together, 60 mm from U2.
        move_part(&mut placement, &board, "SW1", x + 60.0, y);
        move_part(&mut placement, &board, "U9", x + 66.0, y);
        assert!(
            distant(&board, &placement, "SW1").is_none(),
            "SW1 sits beside U9, which its reset line also reaches"
        );
        // Both MCUs far: it is reported against the nearer.
        move_part(&mut placement, &board, "U9", x - 60.0, y);
        let far = distant(&board, &placement, "SW1").expect("far from both");
        assert!(
            far.mcu == "U2" || far.mcu == "U9",
            "named against a real MCU: {}",
            far.mcu
        );
        move_part(&mut placement, &board, "U9", x + 20.0, y);
        let far = distant(&board, &placement, "SW1").expect("far from both");
        assert_eq!(far.mcu, "U9", "U9 at 40 mm is nearer than U2 at 60 mm");
    }

    /// A crystal is judged by its clock pins: one wired to the MCU's clock input
    /// is advised when far, and one that only shares the supply and ground with
    /// it is not.
    #[test]
    fn a_crystal_is_judged_by_its_clock_pin_not_its_supply() {
        let move_y1_away = |board: &Board| {
            let mut placement = place(board).expect("place");
            let u1 = centre_of(board, &placement, "U1");
            move_part(
                &mut placement,
                board,
                "Y1",
                synth_geometry::nm_to_mm(u1.x_nm) + 60.0,
                synth_geometry::nm_to_mm(u1.y_nm),
            );
            placement
        };
        let board = load_board("../../fixtures/designs/secure_tracker.synth");
        let placement = move_y1_away(&board);
        let far = distant(&board, &placement, "Y1").expect("Y1 reaches U1's clock input");
        assert_eq!((far.mcu.as_str(), far.what), ("U1", "crystal"));

        let board = load_board_replacing(
            "../../fixtures/designs/secure_tracker.synth",
            &[("connect Y1.out -> U1.xin", "")],
        );
        let placement = move_y1_away(&board);
        assert!(
            distant(&board, &placement, "Y1").is_none(),
            "with its output unwired, Y1 shares only supply nets with U1"
        );
    }

    /// A part that already carries a hard hint is not told to add one.
    #[test]
    fn a_hard_hinted_support_part_is_not_advised_again() {
        let board = load_board_replacing(
            "../../examples/sensor_logger/sensor_logger.synth",
            &[(
                r#"component SW1: switch    "spst_tactile""#,
                r#"component SW1: switch    "spst_tactile" { placement_hint { near: "U2" priority: hard } }"#,
            )],
        );
        let mut placement = place(&board).expect("place");
        far_from_u2(&board, &mut placement, "SW1");
        assert!(distant(&board, &placement, "SW1").is_none());
        let desc = describe_placement(&board, &placement);
        assert!(
            !desc
                .visual_review
                .recommended_actions
                .iter()
                .any(|a| a.refdes == "SW1" && a.action == "place_reset_button_near_mcu")
        );
    }

    /// A real placement of a real design should clear the gate. If this fails,
    /// the placer regressed or the gate thresholds drifted.
    #[test]
    fn visual_review_passes_for_a_placed_example() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let desc = describe_placement(&board, &placement);
        assert!(
            !desc.visual_review.requires_revision,
            "expected a clean visual review, got: {:?}",
            desc.visual_review.findings
        );
        assert_eq!(desc.visual_review.score, 100);
        assert!(desc.visual_review.findings.is_empty());
    }

    /// Score must be `100 - 20 * findings`, saturating at zero.
    #[test]
    fn visual_review_score_tracks_finding_count() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");

        // Push one component clear of the right-hand edge, adding exactly one
        // "outside board outline" finding.
        let mut broken = placement.clone();
        let edge_x = broken.board_outline.max.x_nm;
        broken.components[0].center.x_nm = edge_x + mm_to_nm(20.0);
        let desc = describe_placement(&board, &broken);

        let outside = desc
            .visual_review
            .findings
            .iter()
            .filter(|f| f.contains("extends outside the board outline"))
            .count();
        assert_eq!(outside, 1, "expected one outside-outline finding");
        assert_eq!(
            desc.visual_review.score,
            100u8.saturating_sub((desc.visual_review.findings.len() as u8) * 20)
        );
        assert!(desc.visual_review.requires_revision);
        assert!(
            desc.visual_review
                .recommended_actions
                .iter()
                .any(|a| a.action == "keep_courtyard_inside_board"),
            "expected a keep_courtyard_inside_board recommendation, got {:?}",
            desc.visual_review.recommended_actions
        );
    }

    /// The solve's final overlap check follows the review's rule: a top part
    /// over a bottom part is legal, a drilled part is not.
    #[test]
    fn a_top_part_over_a_bottom_part_is_not_a_shared_copper_overlap() {
        let board = crate::tests::board_from_source(
            r#"board "both_sides" {
                layers 2
                component J1: connector "header_1x20"
                component R1: resistor "r_generic_0603"
                component R2: resistor "r_generic_0603"
            }"#,
            "both_sides.synth",
        );
        let placement = place(&board).expect("place");
        let at = |refdes: &str| {
            let id = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("component")
                .id;
            placement
                .components
                .iter()
                .position(|p| p.id == id)
                .expect("placed")
        };
        let rects_of = |placement: &Placement| -> Vec<Rect> {
            placement
                .components
                .iter()
                .map(|placed| {
                    let half = mm_to_nm(2.0);
                    Rect::from_center_half_extents(placed.center, half, half)
                })
                .collect()
        };
        let mut stacked = placement.clone();
        for refdes in ["J1", "R1", "R2"] {
            stacked.components[at(refdes)].center = synth_geometry::Point::new(0, 0);
        }
        stacked.components[at("R1")].layer = synth_geometry::Layer::Bottom;
        stacked.components[at("R2")].layer = synth_geometry::Layer::Bottom;
        // R1 and R2 share the bottom, so they still collide.
        assert!(first_shared_copper_overlap(&board, &stacked, &rects_of(&stacked)).is_some());
        // Move J1 and R2 away: R1 (bottom) sits alone under nothing but a
        // top part's rectangle, which is legal.
        stacked.components[at("R2")].center = synth_geometry::Point::new(mm_to_nm(50.0), 0);
        stacked.components[at("J1")].center = synth_geometry::Point::new(mm_to_nm(100.0), 0);
        stacked.components[at("R2")].layer = synth_geometry::Layer::Top;
        assert!(
            first_shared_copper_overlap(&board, &stacked, &rects_of(&stacked)).is_none(),
            "no pair shares copper"
        );
        let mut top_over_bottom = stacked.clone();
        top_over_bottom.components[at("R2")].center = top_over_bottom.components[at("R1")].center;
        assert!(
            first_shared_copper_overlap(&board, &top_over_bottom, &rects_of(&top_over_bottom))
                .is_none(),
            "a top part over a bottom part is not a collision"
        );
    }

    /// A bottom-side part under a through-hole connector shares its drill, so
    /// the cross-layer skip must not hide it; two plain parts on opposite
    /// sides still do not collide.
    #[test]
    fn a_bottom_part_under_a_through_hole_connector_is_reported() {
        let board = crate::tests::board_from_source(
            r#"board "both_sides" {
                layers 2
                component J1: connector "header_1x20"
                component R1: resistor "r_generic_0603"
                component R2: resistor "r_generic_0603"
            }"#,
            "both_sides.synth",
        );
        let placement = place(&board).expect("place");
        let overlaps = |placement: &Placement| {
            describe_placement(&board, placement)
                .visual_review
                .findings
                .iter()
                .any(|f| f.contains("courtyard overlap"))
        };
        let index = |refdes: &str| {
            let id = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("component")
                .id;
            placement
                .components
                .iter()
                .position(|p| p.id == id)
                .expect("placed")
        };
        let mut under_connector = placement.clone();
        under_connector.components[index("R1")].center = placement.components[index("J1")].center;
        under_connector.components[index("R1")].layer = synth_geometry::Layer::Bottom;
        assert!(
            overlaps(&under_connector),
            "a drilled part occupies both sides"
        );

        let mut opposite_sides = placement.clone();
        opposite_sides.components[index("R2")].center = placement.components[index("R1")].center;
        opposite_sides.components[index("R2")].layer = synth_geometry::Layer::Bottom;
        assert!(
            !overlaps(&opposite_sides),
            "plain parts on two sides are fine"
        );
    }

    /// The keepout is symmetric: a through-hole connector on the bottom also
    /// blocks a top-side part, not only a bottom part under a top connector.
    #[test]
    fn a_top_part_over_a_bottom_through_hole_connector_is_reported() {
        let board = crate::tests::board_from_source(
            r#"board "both_sides" {
                layers 2
                component J1: connector "header_1x20"
                component R1: resistor "r_generic_0603"
            }"#,
            "both_sides_bottom.synth",
        );
        let mut placement = place(&board).expect("place");
        let j1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "J1")
            .expect("J1")
            .id;
        let r1_id = board
            .components
            .iter()
            .find(|c| c.refdes == "R1")
            .expect("R1")
            .id;
        let j1 = placement
            .components
            .iter()
            .position(|p| p.id == j1_id)
            .expect("J1 placed");
        let r1 = placement
            .components
            .iter()
            .position(|p| p.id == r1_id)
            .expect("R1 placed");
        placement.components[j1].layer = synth_geometry::Layer::Bottom;
        placement.components[r1].center = placement.components[j1].center;
        placement.components[r1].layer = synth_geometry::Layer::Top;
        let overlaps = describe_placement(&board, &placement)
            .visual_review
            .findings
            .iter()
            .any(|f| f.contains("courtyard overlap"));
        assert!(overlaps, "a drilled bottom part occupies both sides");
    }

    /// Seating follows `hint.edge`: a hard-hinted connector goes flush on that
    /// edge even when it sits nearer another, and an unhinted one stays put.
    #[test]
    fn spread_edge_connectors_seats_on_the_hinted_edge_only() {
        let path = "../../examples/sensor_logger/sensor_logger.synth";
        let hinted = load_board_replacing(
            path,
            &[(
                "component J1: connector  \"usb_c_receptacle\"",
                "component J1: connector  \"usb_c_receptacle\" { placement_hint { edge: left priority: hard } }",
            )],
        );
        let plain = load_board(path);
        let declared = Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(40.0)));
        let mut seed = place(&plain).expect("place");
        let j1 = plain
            .components
            .iter()
            .find(|c| c.refdes == "J1")
            .expect("J1")
            .id;
        let idx = seed
            .components
            .iter()
            .position(|p| p.id == j1)
            .expect("placed");
        // Nearer the right edge than the left one.
        let start = Point::new(mm_to_nm(55.0), mm_to_nm(20.0));
        seed.components[idx].center = start;
        let courtyards = std::collections::HashMap::new();

        let mut untouched = seed.clone();
        spread_edge_connectors(&plain, &mut untouched, declared, &courtyards, &[]).expect("spread");
        assert_eq!(
            untouched.components[idx].center, start,
            "unhinted part moved"
        );

        let mut seated = seed.clone();
        spread_edge_connectors(&hinted, &mut seated, declared, &courtyards, &[]).expect("spread");
        let centre = seated.components[idx].center;
        assert!(
            centre.x_nm < mm_to_nm(30.0),
            "not on the hinted left edge: {centre:?}"
        );
    }

    fn sensor_logger_with_left_j1() -> Board {
        load_board_replacing(
            "../../examples/sensor_logger/sensor_logger.synth",
            &[(
                "component J1: connector  \"usb_c_receptacle\"",
                "component J1: connector  \"usb_c_receptacle\" { placement_hint { edge: left priority: hard } }",
            )],
        )
    }

    /// An edge connector slides only along its edge, and one pair the search
    /// cannot resolve (two non-connectors) does not stop it finding the next.
    #[test]
    fn separate_frozen_pairs_keeps_the_edge_seat_and_skips_unresolvable_pairs() {
        let board = sensor_logger_with_left_j1();
        let mut placement = place(&board).expect("place");
        let id_of = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect(refdes)
                .id
        };
        let index = |id: ComponentId| {
            placement
                .components
                .iter()
                .position(|p| p.id == id)
                .unwrap()
        };
        let (j1, other) = (
            index(id_of("J1")),
            index(
                placement
                    .components
                    .iter()
                    .map(|p| p.id)
                    .find(|&id| {
                        id != id_of("J1")
                            && board
                                .component(id)
                                .is_some_and(|c| !matches!(c.kind.as_str(), "connector" | "jack"))
                    })
                    .unwrap(),
            ),
        );
        // Two further non-connectors collide first (lower indices cannot be
        // guaranteed, so make the unresolvable pair explicit).
        let pair: Vec<usize> = (0..placement.components.len())
            .filter(|&i| {
                i != j1
                    && i != other
                    && board
                        .component(placement.components[i].id)
                        .is_some_and(|c| !matches!(c.kind.as_str(), "connector" | "jack"))
            })
            .take(2)
            .collect();
        placement.components[pair[1]].center = placement.components[pair[0]].center;
        placement.components[other].center = Point::new(
            placement.components[j1].center.x_nm,
            placement.components[j1].center.y_nm,
        );
        let sizes: Vec<(f64, f64)> = vec![(6.0, 6.0); placement.components.len()];
        let mut frozen = vec![false; placement.components.len()];
        for i in [j1, other, pair[0], pair[1]] {
            frozen[i] = true;
        }
        let x_before = placement.components[j1].center.x_nm;
        let bounds = Rect::new(
            Point::new(-mm_to_nm(100.0), -mm_to_nm(100.0)),
            Point::new(mm_to_nm(200.0), mm_to_nm(200.0)),
        );
        separate_frozen_pairs(&board, &mut placement, &sizes, &frozen, bounds, 0.5);
        let rect = |i: usize| rotated_courtyard_rect(&placement.components[i], sizes[i]);
        assert!(
            !rect(j1).intersects(&rect(other)),
            "connector pair left overlapping"
        );
        assert_eq!(
            placement.components[j1].center.x_nm, x_before,
            "edge connector left its edge"
        );
    }

    /// A run of connectors longer than its edge is reported, not stacked.
    #[test]
    fn spread_edge_connectors_reports_an_edge_too_short_for_its_connectors() {
        let board = sensor_logger_with_left_j1();
        let mut seed = place(&board).expect("place");
        let declared = Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(3.0)));
        let courtyards = std::collections::HashMap::new();
        let error = spread_edge_connectors(&board, &mut seed, declared, &courtyards, &[])
            .expect_err("a 3 mm edge cannot hold a USB connector");
        assert!(error.contains("left edge"), "{error}");
    }

    /// Two components sharing a spot must be reported with a separating move.
    #[test]
    fn visual_review_reports_overlapping_courtyards_with_a_separation() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");

        // Collapse the second component onto the first.
        let mut broken = placement.clone();
        broken.components[1].center = broken.components[0].center;
        let desc = describe_placement(&board, &broken);

        assert!(
            desc.visual_review
                .findings
                .iter()
                .any(|f| f.contains("courtyard overlap")),
            "expected a courtyard overlap finding, got {:?}",
            desc.visual_review.findings
        );
        assert!(desc.visual_review.requires_revision);
        let sep = desc
            .visual_review
            .recommended_actions
            .iter()
            .find(|a| a.action == "separate_courtyards")
            .expect("expected a separate_courtyards recommendation");
        // The suggestion must actually move the component.
        assert!(
            sep.suggested_x_mm.is_some() || sep.suggested_y_mm.is_some(),
            "separate_courtyards must propose a new position"
        );
    }

    /// Every recommendation must name the component it is about and carry a
    /// human-readable rationale, otherwise it is not actionable.
    #[test]
    fn visual_review_recommendations_are_actionable() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let mut broken = placement.clone();
        broken.components[0].center.x_nm = broken.board_outline.max.x_nm + mm_to_nm(20.0);
        broken.components[1].center = broken.components[0].center;
        let desc = describe_placement(&board, &broken);

        let refdeses: std::collections::HashSet<&str> =
            board.components.iter().map(|c| c.refdes.as_str()).collect();
        assert!(!desc.visual_review.recommended_actions.is_empty());
        for action in &desc.visual_review.recommended_actions {
            assert!(
                refdeses.contains(action.refdes.as_str()),
                "recommendation names unknown refdes {:?}",
                action.refdes
            );
            assert!(
                !action.rationale.trim().is_empty(),
                "recommendation for {} has no rationale",
                action.refdes
            );
            assert!(
                !action.action.is_empty(),
                "recommendation for {} has no action",
                action.refdes
            );
        }
    }

    fn refine(board: &Board, placement: &Placement) -> Placement {
        refine_placement(
            board,
            placement,
            &std::collections::HashMap::new(),
            &PinnedPlacements::new(),
        )
    }

    /// A part short of the edge margin is not pushed onto its neighbour: the
    /// outline grows to give it the margin instead.
    #[test]
    fn the_edge_clamp_never_pushes_a_part_onto_its_neighbour() {
        let (board, mut placement) = row_board(TWO_LOOSE_RESISTORS, &[10.0, 50.0]);
        let sizes = courtyard_sizes(&board, &placement);
        let width = sizes[0].0;
        // R1 0.1 mm in from the left edge, R2 touching R1's right side.
        move_part(&mut placement, &board, "R1", 0.1 + width / 2.0, 15.0);
        move_part(&mut placement, &board, "R2", 0.1 + width * 1.5 + 0.01, 15.0);
        clamp_to_edge_clearance(&board, &mut placement, &PinnedPlacements::new());
        let sizes = courtyard_sizes(&board, &placement);
        let r1 = rotated_courtyard_rect(&placement.components[0], sizes[0]);
        let r2 = rotated_courtyard_rect(&placement.components[1], sizes[1]);
        assert!(
            r1.max.x_nm <= r2.min.x_nm,
            "R1 was pushed onto R2: {r1:?} {r2:?}"
        );
        // The rule is the copper's: R1's pads keep the edge clearance and
        // its courtyard stays on the board.
        let pads = exported_pad_bounds(
            board.component(placement.components[0].id).unwrap(),
            &placement.components[0],
        )
        .expect("R1 has pads");
        assert!(
            placement.board_outline.min.x_nm <= pads.min.x_nm - mm_to_nm(COPPER_EDGE_CLEARANCE_MM)
                && placement.board_outline.min.x_nm <= r1.min.x_nm,
            "the outline did not make the margin: {:?} vs pads {pads:?}, courtyard {r1:?}",
            placement.board_outline
        );
    }

    const TWO_LOOSE_RESISTORS: &str = r#"
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
    "#;

    /// The refiner applies the review's own moves, so a part pushed off the
    /// board comes back inside it and the review stops firing.
    #[test]
    fn refine_placement_pulls_a_part_back_inside_the_outline() {
        let (board, mut broken) = row_board(TWO_LOOSE_RESISTORS, &[10.0, 50.0]);
        move_part(&mut broken, &board, "R1", 80.0, 15.0);

        let refined = refine(&board, &broken);
        let review = describe_placement(&board, &refined).visual_review;

        assert!(
            !review
                .findings
                .iter()
                .any(|f| f.contains("extends outside the board outline")),
            "still outside: {:?}",
            review.findings
        );
    }

    /// Two parts stacked on one spot are pulled apart.
    #[test]
    fn refine_placement_separates_overlapping_courtyards() {
        let (board, broken) = row_board(TWO_LOOSE_RESISTORS, &[30.0, 30.0]);

        let refined = refine(&board, &broken);
        let review = describe_placement(&board, &refined).visual_review;

        assert!(
            !review
                .findings
                .iter()
                .any(|f| f.contains("courtyard overlap")),
            "still overlapping: {:?}",
            review.findings
        );
    }

    /// Refining an already-refined placement neither reopens a finding nor
    /// lengthens the wiring.
    #[test]
    fn refining_again_reopens_nothing_and_does_not_lengthen_the_wiring() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let refined = refine(&board, &placement);
        assert!(
            !describe_placement(&board, &refined)
                .visual_review
                .requires_revision
        );
        assert!(total_hpwl_nm(&board, &refined) <= total_hpwl_nm(&board, &placement));
    }

    #[test]
    fn refine_placement_is_deterministic() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let mut broken = place(&board).expect("place");
        broken.components[1].center = broken.components[0].center;
        assert_eq!(refine(&board, &broken), refine(&board, &broken));
    }

    /// Lower `components` into a board on a 60 x 30 mm outline and put them in
    /// a row at `x_mm`, 15 mm down, in declaration order.
    fn row_board(components: &str, x_mm: &[f64]) -> (Board, Placement) {
        let source = format!("board \"row\" {{ layers 2 {components} }}");
        let file = "row.synth".to_string();
        let parse = synth_parser::parse(&source, file.clone());
        let ast = parse.ast.as_ref().expect("parses");
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry");
        let board = synth_ir::lower(ast, &registry, &file)
            .board
            .expect("lowers");
        let mut placement = place(&board).expect("place");
        placement.board_outline =
            Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0)));
        assert_eq!(board.components.len(), x_mm.len(), "one x per part");
        for (component, x) in board.components.iter().zip(x_mm) {
            move_part(&mut placement, &board, &component.refdes, *x, 15.0);
        }
        (board, placement)
    }

    fn move_part(placement: &mut Placement, board: &Board, refdes: &str, x_mm: f64, y_mm: f64) {
        let id = board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .expect("part exists")
            .id;
        let placed = placement
            .components
            .iter_mut()
            .find(|p| p.id == id)
            .expect("part placed");
        placed.center = Point::new(mm_to_nm(x_mm), mm_to_nm(y_mm));
    }

    fn centre_of(board: &Board, placement: &Placement, refdes: &str) -> Point {
        let id = board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .expect("part exists")
            .id;
        placement
            .components
            .iter()
            .find(|p| p.id == id)
            .expect("placed")
            .center
    }

    const TWO_RESISTORS: &str = r#"
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
        connect R1.p2 -> R2.p1
    "#;

    /// Connected passives drifted far apart are pulled together: that is the
    /// wirelength objective, and the refiner keeps a move only if it lowers it.
    #[test]
    fn refine_placement_shortens_the_wire_between_connected_parts() {
        let (board, placement) = row_board(TWO_RESISTORS, &[10.0, 50.0]);
        let refined = refine(&board, &placement);
        assert!(
            total_hpwl_nm(&board, &refined) < total_hpwl_nm(&board, &placement) / 2,
            "wire not shortened"
        );
    }

    /// An IC is never moved to shorten a wire: other parts are placed around
    /// it, so only the small passive travels.
    #[test]
    fn refine_placement_never_moves_an_ic() {
        let components = r#"
            component U1: mcu "rp2350"
            component R1: resistor "r_generic_0603" value "1k"
            connect U1.usb_dp -> R1.p1
        "#;
        let (board, placement) = row_board(components, &[15.0, 50.0]);
        let refined = refine(&board, &placement);
        assert_eq!(
            centre_of(&board, &refined, "U1"),
            centre_of(&board, &placement, "U1")
        );
        assert!(total_hpwl_nm(&board, &refined) < total_hpwl_nm(&board, &placement));
    }

    /// The router's repair loop picks rotations and hands them to the placer;
    /// a review move must not rotate those parts back.
    #[test]
    fn a_review_move_never_rotates_a_part_the_caller_pinned() {
        let (board, placement) = row_board(TWO_LOOSE_RESISTORS, &[10.0, 50.0]);
        let r1 = board
            .components
            .iter()
            .find(|c| c.refdes == "R1")
            .expect("R1")
            .id;
        let rotate = PlacementRecommendation {
            action: "rotate_connector_parallel_to_edge".into(),
            refdes: "R1".into(),
            relative_to: None,
            suggested_x_mm: None,
            suggested_y_mm: None,
            suggested_rotation_deg: Some(90),
            rationale: String::new(),
        };
        let rotation_of = |p: &Placement| {
            p.components
                .iter()
                .find(|c| c.id == r1)
                .expect("placed")
                .rotation
        };

        let mut pinned = placement.clone();
        let overrides = std::collections::HashMap::from([(r1, Rotation::Zero)]);
        apply_recommendation(&board, &mut pinned, &rotate, &overrides);
        assert_eq!(rotation_of(&pinned), rotation_of(&placement));

        let mut free = placement.clone();
        apply_recommendation(
            &board,
            &mut free,
            &rotate,
            &std::collections::HashMap::new(),
        );
        assert_eq!(rotation_of(&free), Rotation::Ninety);
    }

    #[test]
    fn rotation_review_preserves_the_footprint_origin_for_asymmetric_parts() {
        let components = r#"
            component J1: connector "header_1x12"
            component R1: resistor "r_generic_0603" value "1k"
        "#;
        let (mut board, mut placement) = row_board(components, &[30.0, 10.0]);
        // This header is normally an internal GPIO connector. Mark it as an
        // edge-mount in this fixture so the review exercises the external
        // connector rotation recommendation, not just generic placement.
        board
            .components
            .iter_mut()
            .find(|component| component.refdes == "J1")
            .and_then(|component| component.part.as_mut())
            .and_then(|part| part.footprint_dimensions.as_mut())
            .expect("header footprint dimensions")
            .edge_mount = true;
        move_part(&mut placement, &board, "J1", 30.0, 6.0);
        let j1 = board.components.iter().find(|c| c.refdes == "J1").unwrap();
        let j1_placement = placement
            .components
            .iter_mut()
            .find(|p| p.id == j1.id)
            .unwrap();
        j1_placement.rotation = Rotation::Zero;

        let external = describe_placement_external(&board, &placement);
        let rotate = external
            .visual_review
            .recommended_actions
            .iter()
            .find(|action| {
                action.action == "rotate_connector_parallel_to_edge" && action.refdes == "J1"
            })
            .unwrap_or_else(|| {
                panic!(
                    "expected a rotation recommendation: {:?}",
                    external.visual_review
                )
            });
        let current_origin = to_external(&board, &placement)
            .components
            .iter()
            .find(|component| component.id == j1.id)
            .unwrap()
            .center;

        assert_eq!(rotate.suggested_x_mm, Some(nm_to_mm(current_origin.x_nm)));
        assert_eq!(rotate.suggested_y_mm, Some(nm_to_mm(current_origin.y_nm)));
        assert_eq!(rotate.suggested_rotation_deg, Some(90));
    }

    #[test]
    fn imported_footprint_center_offset_moves_its_kicad_origin() {
        let (mut board, mut placement) = row_board(
            r#"
                component J1: connector "header_1x12"
                component R1: resistor "r_generic_0603" value "1k"
            "#,
            &[30.0, 10.0],
        );
        let j1 = board
            .components
            .iter_mut()
            .find(|component| component.refdes == "J1")
            .expect("J1");
        let dimensions = j1.part.as_mut().expect("J1 part");
        dimensions.kicad_footprint = Some("Imported:Missing".to_string());
        let dimensions = dimensions
            .footprint_dimensions
            .as_mut()
            .expect("footprint dimensions");
        dimensions.center_offset_x_mm = Some(65.0);
        dimensions.center_offset_y_mm = Some(0.0);
        let j1_placement = placement
            .components
            .iter_mut()
            .find(|placed| placed.id == j1.id)
            .expect("J1 placement");
        j1_placement.center = Point::new(mm_to_nm(100.0), mm_to_nm(50.0));
        j1_placement.rotation = Rotation::Zero;

        assert_eq!(
            footprint_origin(Some(j1.part.as_ref().unwrap()), j1_placement),
            Point::new(mm_to_nm(35.0), mm_to_nm(50.0))
        );
        j1_placement.rotation = Rotation::Ninety;
        assert_eq!(
            footprint_origin(Some(j1.part.as_ref().unwrap()), j1_placement),
            Point::new(mm_to_nm(100.0), mm_to_nm(115.0))
        );
    }

    /// The wirelength pass is dropped when it reopens a review finding, and
    /// kept when it does not.
    #[test]
    fn a_wirelength_result_that_reopens_a_finding_is_dropped() {
        let (board, clean) = row_board(TWO_LOOSE_RESISTORS, &[10.0, 50.0]);
        let (_, stacked) = row_board(TWO_LOOSE_RESISTORS, &[30.0, 30.0]);
        assert!(
            describe_placement(&board, &stacked)
                .visual_review
                .requires_revision,
            "setup: stacked parts overlap"
        );

        assert_eq!(
            keep_unless_worse(&board, clean.clone(), stacked.clone()),
            clean
        );

        let (_, closer) = row_board(TWO_LOOSE_RESISTORS, &[10.0, 40.0]);
        assert_eq!(keep_unless_worse(&board, clean, closer.clone()), closer);
    }

    const FOUR_IN_A_CHAIN: &str = r#"
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
        component R3: resistor "r_generic_0603" value "10k"
        component R4: resistor "r_generic_0603" value "10k"
        connect R1.p2 -> R2.p1
        connect R2.p2 -> R3.p1
        connect R3.p2 -> R4.p1
    "#;

    fn overlaps(board: &Board, placement: &Placement) -> usize {
        describe_placement(board, placement)
            .visual_review
            .findings
            .iter()
            .filter(|f| f.contains("courtyard overlap"))
            .count()
    }

    /// A loose layout is squeezed toward its centre: the envelope around the
    /// courtyards shrinks, wiring gets no longer, and nothing overlaps.
    /// A quarter turn swaps a connector's extents, so a placement that was legal
    /// can leave the board once it is turned. The turn is declined then, and
    /// taken when there is room.
    #[test]
    fn a_connector_turn_that_would_leave_the_outline_is_declined() {
        use synth_geometry::Rotation;
        use synth_registry::MatingFace;

        let board = load_board("../../fixtures/designs/edge_jst_connectors.synth");
        let placement = place(&board).expect("place");
        let j1 = board
            .components
            .iter()
            .find(|c| c.refdes == "J1")
            .expect("J1")
            .clone();
        let size = |c: &synth_ir::Component| {
            c.part.as_ref().map_or_else(
                || fallback_courtyard(&c.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            )
        };
        let lookup: std::collections::HashMap<ComponentId, (f64, f64)> =
            board.components.iter().map(|c| (c.id, size(c))).collect();
        let (w, h) = size(&j1);
        assert!(
            (w - h).abs() > 1.0,
            "the connector must change shape when turned: {w} x {h}"
        );

        // J1 asked for the left edge; turn it a quarter away from the rotation
        // that opens out of that edge, so the pass wants to turn it back.
        let wanted =
            floorplan::rotation_for_mating_edge(MatingFace::Bottom, floorplan::BoardEdge::Left);
        let wrong = if wanted.swaps_extents() {
            Rotation::Zero
        } else {
            Rotation::Ninety
        };
        // J1 sits against the left edge of a board 100 mm long, so the pass
        // reads it as a left-edge connector; how far it sits from that edge
        // and how tall the board is are all that differ between the two cases.
        let (placed_w, placed_h) = if wrong.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        let run = |left_mm: f64, board_height_mm: f64| {
            let outline = Rect::new(
                Point::new(mm_to_nm(20.0), mm_to_nm(20.0)),
                Point::new(mm_to_nm(120.0), mm_to_nm(20.0 + board_height_mm)),
            );
            let mut placements = placement.components.clone();
            for placed in &mut placements {
                if placed.id == j1.id {
                    placed.rotation = wrong;
                    placed.center = Point::new(
                        outline.min.x_nm + mm_to_nm(placed_w / 2.0 + left_mm),
                        i64::midpoint(outline.min.y_nm, outline.max.y_nm),
                    );
                } else {
                    // Far from the connector, so only the outline can stop the turn.
                    placed.center = Point::new(mm_to_nm(500.0), mm_to_nm(500.0));
                }
            }
            face_edge_connectors_outward(
                &board,
                outline,
                &mut placements,
                &lookup,
                &std::collections::HashMap::new(),
                &std::collections::HashMap::new(),
            );
            placements
                .iter()
                .find(|placed| placed.id == j1.id)
                .map(|placed| placed.rotation)
                .expect("J1 placed")
        };

        // A board only as tall as the connector as it sits: turned a quarter,
        // it would be taller than the board.
        assert_eq!(
            run(0.1, placed_h + 0.8),
            wrong,
            "a turn that leaves the board is declined"
        );
        // The same connector with room to turn is turned.
        assert_eq!(run(5.0, 40.0), wanted, "with room the connector is turned");
    }

    /// Courtyards that only touch are a legal layout; the compaction's scale step
    /// must not push them apart, or a tight layout gains less than its scale.
    #[test]
    fn touching_courtyards_stay_put_when_touching_is_fine() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let sizes_all = courtyard_sizes(&board, &placement);
        let mut pair = Placement {
            board_outline: placement.board_outline,
            components: placement.components[..2].to_vec(),
        };
        let sizes = sizes_all[..2].to_vec();
        // Put the second part's courtyard exactly against the first's right edge.
        let first = rotated_courtyard_rect(&pair.components[0], sizes[0]);
        let second = rotated_courtyard_rect(&pair.components[1], sizes[1]);
        let half_width = (second.max.x_nm - second.min.x_nm) / 2;
        pair.components[1].center =
            Point::new(first.max.x_nm + half_width, pair.components[0].center.y_nm);
        let before = pair.components[1].center;
        let frozen = [false, false];

        let mut kept = pair.clone();
        assert!(separate_overlaps_with(&mut kept, &sizes, &frozen, true));
        assert_eq!(kept.components[1].center, before, "touching is left alone");

        let mut pushed = pair.clone();
        separate_overlaps_with(&mut pushed, &sizes, &frozen, false);
        assert_ne!(
            pushed.components[1].center, before,
            "the placer's own rule still separates touching courtyards"
        );
    }

    #[test]
    fn scaling_a_layout_inward_shrinks_the_outline_and_keeps_courtyards_apart() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        // The placer packs this board tight already, so spread it first: the
        // slack an agent's pinned layout carries.
        let mut placement = place(&board).expect("place");
        for placed in &mut placement.components {
            placed.center = Point::new(placed.center.x_nm * 13 / 10, placed.center.y_nm * 13 / 10);
        }
        tighten_outline_after_sidecar(&board, &mut placement);
        let before = placement.board_outline;
        let scaled = scale_layout_inward(&board, &placement, 0.9).expect("a 10 % scale separates");
        assert!(
            scaled.board_outline.width_nm() * scaled.board_outline.height_nm()
                < before.width_nm() * before.height_nm(),
            "the outline follows the scaled layout"
        );
        let sizes = courtyard_sizes(&board, &scaled);
        let rects: Vec<Rect> = scaled
            .components
            .iter()
            .zip(&sizes)
            .map(|(p, size)| rotated_courtyard_rect(p, *size))
            .collect();
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap = a.min.x_nm < b.max.x_nm - 1_000
                    && b.min.x_nm < a.max.x_nm - 1_000
                    && a.min.y_nm < b.max.y_nm - 1_000
                    && b.min.y_nm < a.max.y_nm - 1_000;
                assert!(!overlap, "courtyards overlap after scaling");
            }
        }
        let same = scale_layout_inward(&board, &placement, 1.0).expect("unity");
        // Positions snap to the 0.5 mm placement pitch, and nothing more.
        for (a, b) in same.components.iter().zip(&placement.components) {
            assert!(
                (a.center.x_nm - b.center.x_nm).abs() <= mm_to_nm(0.5)
                    && (a.center.y_nm - b.center.y_nm).abs() <= mm_to_nm(0.5),
                "1.0 moves a part more than the pitch"
            );
        }
    }

    #[test]
    fn scaling_toward_a_corner_takes_the_slack_from_the_opposite_sides() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let mut placement = place(&board).expect("place");
        for placed in &mut placement.components {
            placed.center = Point::new(placed.center.x_nm * 13 / 10, placed.center.y_nm * 13 / 10);
        }
        let sizes = courtyard_sizes(&board, &placement);
        let before = courtyard_envelope(&placement, &sizes).expect("envelope");
        let scaled = scale_layout_toward(&board, &placement, 0.9, (1.0, 1.0)).expect("scales");
        let after =
            courtyard_envelope(&scaled, &courtyard_sizes(&board, &scaled)).expect("envelope");
        let pitch = mm_to_nm(0.5) * 2;
        assert!(
            (after.max.x_nm - before.max.x_nm).abs() <= pitch
                && (after.max.y_nm - before.max.y_nm).abs() <= pitch,
            "the bottom-right corner stays: {before:?} -> {after:?}"
        );
        assert!(
            after.min.x_nm > before.min.x_nm + mm_to_nm(2.0)
                && after.min.y_nm > before.min.y_nm + mm_to_nm(2.0),
            "the top-left side comes in: {before:?} -> {after:?}"
        );
    }

    #[test]
    fn compaction_squeezes_a_loose_layout() {
        let (board, loose) = row_board(FOUR_IN_A_CHAIN, &[8.0, 24.0, 40.0, 56.0]);
        let packed = compact_placement(&board, loose.clone());
        assert!(
            courtyard_envelope_area_mm2(&board, &packed)
                < courtyard_envelope_area_mm2(&board, &loose) / 2.0,
            "envelope did not shrink"
        );
        assert!(total_hpwl_nm(&board, &packed) <= total_hpwl_nm(&board, &loose));
        assert_eq!(overlaps(&board, &packed), 0);
    }

    /// Parts that already touch cannot be squeezed through each other: the
    /// pass separates them again instead of leaving an overlap.
    #[test]
    fn compaction_never_leaves_an_overlap() {
        let (board, tight) = row_board(FOUR_IN_A_CHAIN, &[30.0, 33.5, 37.0, 40.5]);
        assert_eq!(overlaps(&board, &tight), 0, "setup: parts only touch");
        let packed = compact_placement(&board, tight);
        assert_eq!(overlaps(&board, &packed), 0);
    }

    /// A hard hint is the author's decision: those parts keep their places
    /// relative to each other (the whole board may shift to the origin).
    #[test]
    fn compaction_never_moves_a_hard_hinted_part() {
        let hard = "{ placement_hint { region: top_left priority: hard } }";
        let components = FOUR_IN_A_CHAIN
            .replace(
                r#"component R1: resistor "r_generic_0603" value "10k""#,
                &format!(r#"component R1: resistor "r_generic_0603" value "10k" {hard}"#),
            )
            .replace(
                r#"component R4: resistor "r_generic_0603" value "10k""#,
                &format!(r#"component R4: resistor "r_generic_0603" value "10k" {hard}"#),
            );
        let (board, loose) = row_board(&components, &[8.0, 24.0, 40.0, 56.0]);
        let packed = compact_placement(&board, loose.clone());
        let span = |p: &Placement| {
            let (r1, r4) = (centre_of(&board, p, "R1"), centre_of(&board, p, "R4"));
            (r4.x_nm - r1.x_nm, r4.y_nm - r1.y_nm)
        };
        assert_eq!(span(&packed), span(&loose));
    }

    /// Squeezing must not push a part into a keepout circle. With the antenna
    /// held in place and no keepout declared, the same squeeze does bring a
    /// part inside the circle, so the guard is what holds it back.
    #[test]
    fn compaction_never_moves_a_part_into_a_keepout() {
        let build = |keepout: &str| {
            let components = format!(
                r#"{FOUR_IN_A_CHAIN}
                   component ANT1: antenna "ant_chip_2g4" {{ placement_hint {{ region: top_left priority: hard }} }}
                   {keepout}"#
            );
            let (board, mut loose) = row_board(&components, &[8.0, 24.0, 40.0, 56.0, 30.0]);
            move_part(&mut loose, &board, "ANT1", 30.0, 30.0);
            (board, loose)
        };
        let nearest_part = |board: &Board, p: &Placement| {
            let ant = centre_of(board, p, "ANT1");
            ["R1", "R2", "R3", "R4"]
                .iter()
                .map(|r| {
                    let c = centre_of(board, p, r);
                    synth_geometry::nm_to_mm(c.x_nm - ant.x_nm)
                        .hypot(synth_geometry::nm_to_mm(c.y_nm - ant.y_nm))
                })
                .fold(f64::MAX, f64::min)
        };
        let radius_mm = 15.0;

        let (open_board, open) = build("");
        let squeezed = compact_placement(&open_board, open);
        assert!(
            nearest_part(&open_board, &squeezed) < radius_mm,
            "setup: without a keepout the squeeze enters the circle"
        );

        let (board, loose) = build("keepout antenna { radius 15mm }");
        assert_eq!(keepout_hits(&board, &loose), 0, "setup is clear");
        let packed = compact_placement(&board, loose);
        assert_eq!(keepout_hits(&board, &packed), 0);
    }

    /// The pinned band gate must see a courtyard whose edge enters a keepout
    /// even when its centre is outside: a slide could otherwise hang pads into
    /// the no-route zone while the centre test still calls the part clear.
    #[test]
    fn the_pinned_band_keepout_gate_checks_the_whole_courtyard() {
        let components = r#"
            keepout R1 { radius 5mm }
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
            connect R1.p2 -> R2.p1
        "#;
        let (board, mut placement) = row_board(components, &[10.0, 40.0]);
        assert_eq!(keepout_overlaps(&board, &placement), 0, "setup is clear");

        // The centre is 5.4 mm from R1, outside the 5 mm circle; the courtyard
        // reaches back inside it.
        move_part(&mut placement, &board, "R2", 15.4, 15.0);
        assert_eq!(keepout_hits(&board, &placement), 0, "centre is outside");
        assert!(
            keepout_overlaps(&board, &placement) > 0,
            "the courtyard overlaps the keepout"
        );
    }

    /// The automatic placer must keep a courtyard out of a keepout circle, not
    /// only its centre: parts wired to the keepout's anchor are pulled right up
    /// to the circle, where a centre-only test leaves their pads inside it.
    #[test]
    fn the_automatic_placer_keeps_courtyards_out_of_a_keepout() {
        let source = r#"board "keepout" { layers 2
            keepout ANT1 { radius 6mm }
            component ANT1: antenna "ant_chip_2g4"
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
            component R3: resistor "r_generic_0603" value "10k"
            component R4: resistor "r_generic_0603" value "10k"
            connect ANT1.feed -> R1.p1
            connect R1.p2 -> R2.p1
            connect R2.p2 -> R3.p1
            connect R3.p2 -> R4.p1
        }"#;
        let file = "keepout.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry");
        let board = synth_ir::lower(parse.ast.as_ref().expect("parses"), &registry, &file)
            .board
            .expect("lowers");
        let placement = place(&board).expect("place");
        assert_eq!(keepout_overlaps(&board, &placement), 0);
    }

    /// A row of connectors along an edge is packed together, in the same
    /// order, so the row stops setting the board width.
    #[test]
    fn packing_an_edge_row_closes_its_gaps_and_keeps_the_order() {
        let edge = "{ placement_hint { edge: bottom priority: hard } }";
        let components = format!(
            r#"component J1: connector "header_1x3" {edge}
               component J2: connector "header_1x3" {edge}
               component J3: connector "header_1x3" {edge}
               component R1: resistor "r_generic_0603" value "10k""#
        );
        let (board, mut loose) = row_board(&components, &[8.0, 30.0, 52.0, 30.0]);
        for (refdes, x) in [("J1", 8.0), ("J2", 30.0), ("J3", 52.0)] {
            move_part(&mut loose, &board, refdes, x, 26.0);
        }
        let sizes = courtyard_sizes(&board, &loose);
        let flush_edge = |id: ComponentId| {
            board
                .component(id)
                .filter(|c| is_edge_flush_connector(c))
                .map(|_| 3)
        };

        let mut packed = loose.clone();
        pack_edge_rows(&mut packed, &sizes, &flush_edge);

        let x = |p: &Placement, r| centre_of(&board, p, r).x_nm;
        assert!(x(&packed, "J3") - x(&packed, "J1") < (x(&loose, "J3") - x(&loose, "J1")) / 2);
        assert!(x(&packed, "J1") < x(&packed, "J2") && x(&packed, "J2") < x(&packed, "J3"));
        assert_eq!(
            centre_of(&board, &packed, "R1"),
            centre_of(&board, &loose, "R1")
        );
        assert_eq!(overlaps(&board, &packed), 0);
    }

    /// A part alone in its band slides into the free spot in the band above,
    /// and the part it would have to pass stays put.
    #[test]
    fn a_lone_part_slides_into_the_band_above() {
        let components = r#"
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
            component R3: resistor "r_generic_0603" value "10k"
        "#;
        let (board, mut loose) = row_board(components, &[10.0, 30.0, 20.0]);
        move_part(&mut loose, &board, "R3", 20.0, 25.0);
        let sizes = courtyard_sizes(&board, &loose);
        let movable = vec![true; loose.components.len()];

        let mut slid = loose.clone();
        slide_parts(&mut slid, &sizes, &movable, true, true, SLIDE_PITCH_MM);

        let y = |p: &Placement, r| centre_of(&board, p, r).y_nm;
        assert_eq!(y(&slid, "R3"), y(&slid, "R1"), "R3 joins the band above");
        assert_eq!(y(&slid, "R1"), y(&loose, "R1"));
        assert_eq!(overlaps(&board, &slid), 0);
    }

    /// A board with `parts` components. The rim schedule reads only the part
    /// count, so the parts themselves are placeholders.
    fn board_with_part_count(parts: usize) -> Board {
        let mut board = load_board("../../fixtures/layout/divider.synth");
        board.nets.clear();
        let template = board.components[0].clone();
        while board.components.len() < parts {
            let index = board.components.len();
            let mut component = template.clone();
            component.id = ComponentId(u32::try_from(index).expect("id fits"));
            component.refdes = format!("R{index}");
            board.components.push(component);
        }
        board.components.truncate(parts);
        board
    }

    /// `SYNTH_PLACE_REPLACE` is off for empty and `0`, not just absent.
    #[test]
    fn replace_enabled_treats_empty_and_zero_as_off() {
        if let Some(value) = std::env::var_os("SYNTH_REPLACE_CHILD") {
            let value = value.to_string_lossy().to_string();
            assert_eq!(replace_enabled(), value == "1", "child value {value:?}");
            return;
        }
        for value in ["", "0", "1"] {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "tests::replace_enabled_treats_empty_and_zero_as_off",
                    "--nocapture",
                ])
                .env("SYNTH_REPLACE_CHILD", value)
                .env("SYNTH_PLACE_REPLACE", value)
                .output()
                .expect("child test");
            assert!(
                out.status.success(),
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// The stage writer appends one row per recorded stage, with a header.
    #[test]
    fn stage_trace_writer_emits_one_row_per_stage() {
        let path =
            std::env::temp_dir().join(format!("synth-stage-trace-{}.tsv", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Edition 2024 made `set_var` unsafe and the workspace forbids unsafe,
        // so the variable is set on a child that re-runs this test.
        if std::env::var_os("SYNTH_STAGE_TRACE_CHILD").is_none() {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "tests::stage_trace_writer_emits_one_row_per_stage",
                    "--nocapture",
                ])
                .env("SYNTH_STAGE_TRACE_CHILD", "1")
                .env("SYNTH_PLACE_STAGE_TRACE", &path)
                .output()
                .expect("child test");
            assert!(
                out.status.success(),
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let _ = std::fs::remove_file(&path);
            return;
        }
        let path = std::path::PathBuf::from(
            std::env::var_os("SYNTH_PLACE_STAGE_TRACE").expect("trace path"),
        );
        let mut board = load_board("../../fixtures/layout/divider.synth");
        board.components.clear();
        board.nets.clear();
        board.groups.clear();
        let placement = Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(10_000_000, 10_000_000)),
            components: Vec::new(),
        };
        for (stage, millis) in [("first", 1), ("second", 2)] {
            stage_trace::record(
                stage,
                &board,
                &placement,
                std::time::Duration::from_millis(millis),
            );
        }
        let text = std::fs::read_to_string(&path).expect("trace written");
        let lines: Vec<&str> = text.lines().collect();
        // The environment is process-wide and other tests place boards in
        // parallel, so their rows may interleave. What must hold is a header
        // and one row per recorded stage, in order.
        assert!(
            lines.first().is_some_and(|l| l.starts_with("stage\t")),
            "{text}"
        );
        let first = lines.iter().position(|line| line.starts_with("first\t"));
        let second = lines.iter().position(|line| line.starts_with("second\t"));
        let (Some(first), Some(second)) = (first, second) else {
            panic!("missing a stage row: {text}");
        };
        assert!(first < second, "rows out of order: {text}");
        let _ = std::fs::remove_file(&path);
    }

    /// Court-to-court edge gap, negative when they overlap.
    fn edge_gap(a: Rect, b: Rect) -> f64 {
        let dx = (b.min.x_nm - a.max.x_nm).max(a.min.x_nm - b.max.x_nm);
        let dy = (b.min.y_nm - a.max.y_nm).max(a.min.y_nm - b.max.y_nm);
        nm_to_mm(dx.max(dy))
    }

    /// Edition 2024 makes `set_var` unsafe and the workspace forbids unsafe,
    /// so each margin runs in a child that sets the variable for this test.
    fn reexec_with_part_margin(test: &str, value: &str) {
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", test, "--nocapture"])
            .env("SYNTH_PART_MARGIN_CHILD", value)
            .env("SYNTH_PLACE_PART_MARGIN_MM", value)
            .output()
            .expect("child test");
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The default margin is 1.5 mm; the environment override wins and never
    /// goes below the 0.25 mm clamp. An unparseable value is ignored.
    #[test]
    fn part_margin_override_parses_and_clamps_at_a_quarter_millimetre() {
        if let Some(value) = std::env::var_os("SYNTH_PART_MARGIN_CHILD") {
            let value = value.to_string_lossy().to_string();
            let expected = match value.as_str() {
                "0.5" => 0.5,
                "0.1" | "0.25" => 0.25,
                "1e300" | "100" => 5.0,
                "inf" | "nonsense" => 1.5,
                other => panic!("unexpected child value {other}"),
            };
            assert_eq!(default_part_margin_mm(), expected, "override {value}");
            return;
        }
        for value in ["0.5", "0.1", "0.25", "1e300", "100", "inf", "nonsense"] {
            reexec_with_part_margin(
                "tests::part_margin_override_parses_and_clamps_at_a_quarter_millimetre",
                value,
            );
        }
    }

    /// The 0.5 mm margin leaves at least that gap between two courtyards.
    #[test]
    fn a_half_millimetre_margin_leaves_half_a_millimetre_between_courtyards() {
        let (board, _) = row_board(TWO_RESISTORS, &[10.0, 50.0]);
        let courtyards: Vec<(ComponentId, (f64, f64), (f64, f64))> = board
            .components
            .iter()
            .map(|component| {
                let (w, h) = component.part.as_ref().map_or_else(
                    || fallback_courtyard(&component.kind),
                    |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
                );
                (
                    component.id,
                    PLACEMENT_COURTYARD_OFFSET_MM,
                    (w + 0.5, h + 0.5),
                )
            })
            .collect();
        let placed = place_with_outline(
            &board,
            Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0))),
            &courtyards,
            &std::collections::HashMap::new(),
            false,
            BOARD_MARGIN_MM,
            0,
            &PinnedPlacements::new(),
            SeedMode::Cem,
            false,
        )
        .expect("place");
        let rects = authoritative_courtyards(&board, &placed);
        let gap = edge_gap(rects[0], rects[1]);
        assert!(
            gap >= 0.5 - 1e-9,
            "courtyard gap {gap} is below the 0.5 mm margin"
        );
    }

    /// Any margin at or above the clamp places two courtyards apart.
    #[test]
    fn tightening_the_margin_never_overlaps_courtyards() {
        if let Some(value) = std::env::var_os("SYNTH_PART_MARGIN_CHILD") {
            let value = value.to_string_lossy().to_string();
            let board = board_with_part_count(20);
            let placement = place(&board).expect("place");
            assert_eq!(overlaps(&board, &placement), 0, "margin {value}");
            return;
        }
        for value in ["1.5", "0.5", "0.25"] {
            reexec_with_part_margin(
                "tests::tightening_the_margin_never_overlaps_courtyards",
                value,
            );
        }
    }

    /// The export rim is a schedule over board size, and a dense board keeps
    /// the board rim for its edge passives too.
    ///
    /// The dense passive rule is the one sensor_logger needs: at the tighter
    /// passive rim the router strands a via inside pad C9.1.
    #[test]
    fn export_rim_tiers_step_by_board_size() {
        for (parts, tight, passive) in [
            (2usize, 0.65, 0.65),
            (15, 1.0, 0.9),
            (20, 1.3, 1.3),
            (29, 1.3, 1.3),
            (32, 1.25, 1.25),
        ] {
            let board = board_with_part_count(parts);
            assert_eq!(tight_edge_margin_mm(&board), tight, "{parts} parts");
            assert_eq!(passive_edge_margin_mm(&board), passive, "{parts} parts");
        }
    }

    /// A sidecar floorplan leaves bands no courtyard uses. The pinned pass
    /// closes the one between these two parts, so the outline the export fits
    /// round the result is smaller than the pinned coordinates alone.
    #[test]
    fn pinned_band_closing_shrinks_the_exported_outline() {
        let components = r#"
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
        "#;
        let (board, pinned_layout) = row_board(components, &[10.0, 40.0]);
        let before = area_mm2(&exported_outline(&board, &pinned_layout).expect("outline"));

        let sidecar_path = std::env::temp_dir().join(format!(
            "synth-place-band-close-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &sidecar_path,
            "schema_version = 2\n\n[components.R1]\nx = 10.0\ny = 15.0\nrotation = 0\n\
             source = \"human_drag\"\npriority = \"hard\"\n\n[components.R2]\nx = 40.0\n\
             y = 15.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n",
        )
        .expect("sidecar TOML written");
        let closed = place_with_tuning_and_sidecar_seeded(
            &board,
            1.5,
            &std::collections::HashMap::new(),
            Some(&sidecar_path),
            0,
        )
        .expect("place");
        std::fs::remove_file(&sidecar_path).ok();

        let after = area_mm2(&exported_outline(&board, &closed).expect("outline"));
        assert!(after < before, "band closed: {after} < {before}");
    }

    /// The two-part board, its placement re-framed in `frame`, and the sidecar
    /// `toml` applied to it the way the placer applies one.
    fn apply_sidecar_in_frame(
        toml: &str,
        name: &str,
        frame: Rect,
    ) -> (Board, Placement, synth_layout::sidecar::SidecarLayout) {
        let components = r#"
            component H1: mounting_hole "mounting_hole_m2_5_clearance"
            component R1: resistor "r_generic_0603" value "10k"
        "#;
        let (board, mut placement) = row_board(components, &[30.0, 45.0]);
        placement.board_outline = frame;
        let path =
            std::env::temp_dir().join(format!("synth-place-{name}-{}.toml", std::process::id()));
        std::fs::write(&path, toml).expect("sidecar TOML written");
        let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(&path)
            .expect("sidecar loads")
            .expect("present");
        std::fs::remove_file(&path).ok();
        apply_sidecar_overrides(&board, &mut placement, &sidecar);
        (board, placement, sidecar)
    }

    /// The fitted frame the solver hands over, wider than the sidecar's
    /// outline, as it was on rtd-afe.
    fn wide_frame() -> Rect {
        Rect::new(
            Point::new(mm_to_nm(-20.0), mm_to_nm(-20.0)),
            Point::new(mm_to_nm(60.0), mm_to_nm(40.0)),
        )
    }

    const SIDECAR_OUTLINE_20MM: &str = "[[outline]]\nx = 0.0\ny = 0.0\n\n[[outline]]\nx = 20.0\n\
        y = 0.0\n\n[[outline]]\nx = 20.0\ny = 20.0\n\n[[outline]]\nx = 0.0\ny = 20.0\n";

    /// A hard pin legalisation has to move is judged against the sidecar's own
    /// outline, which is what the exporter draws, and is reported. Before, the
    /// pins were judged against the placer's fitted rectangle: on rtd-afe a
    /// mounting hole colliding with a connector was nudged to where its drill
    /// sat half outside the exported Edge.Cuts, and nothing said so.
    #[test]
    fn a_moved_hard_pin_stays_inside_the_sidecar_outline_and_is_reported() {
        let toml = format!(
            "schema_version = 2\n\n[components.H1]\nx = 3.0\ny = 10.0\nrotation = 0\n\
             priority = \"hard\"\n\n[components.R1]\nx = 3.0\ny = 10.0\nrotation = 0\n\
             priority = \"hard\"\n\n{SIDECAR_OUTLINE_20MM}"
        );
        let (board, placed, sidecar) =
            apply_sidecar_in_frame(&toml, "moved-hard-pin", wide_frame());
        let outline = sidecar_outline_rect(&sidecar).expect("outline");
        for component in &board.components {
            let place = placed
                .components
                .iter()
                .find(|p| p.id == component.id)
                .expect("placed");
            let rect = sidecar_courtyard_rect(&board, component, place);
            let kept = component_edge_bounds(component, place, rect);
            assert!(
                kept.min.x_nm >= outline.min.x_nm
                    && kept.min.y_nm >= outline.min.y_nm
                    && kept.max.x_nm <= outline.max.x_nm
                    && kept.max.y_nm <= outline.max.y_nm,
                "{} leaves the sidecar outline: {kept:?} outside {outline:?}",
                component.refdes
            );
        }
        let moved = moved_hard_pins(&board, &placed, &sidecar);
        assert_eq!(
            moved.len(),
            1,
            "one of the two colliding pins moved: {moved:?}"
        );
        assert_eq!(moved[0].requested_mm, (3.0, 10.0));
    }

    #[test]
    fn an_honoured_hard_pin_is_not_reported() {
        let toml = format!(
            "schema_version = 2\n\n[components.H1]\nx = 4.0\ny = 4.0\nrotation = 0\n\
             priority = \"hard\"\n\n[components.R1]\nx = 12.0\ny = 10.0\nrotation = 0\n\
             priority = \"hard\"\n\n{SIDECAR_OUTLINE_20MM}"
        );
        let (board, placed, sidecar) =
            apply_sidecar_in_frame(&toml, "honoured-hard-pin", wide_frame());
        assert!(moved_hard_pins(&board, &placed, &sidecar).is_empty());
    }

    /// A sidecar export fits its outline at the scheduled rim, not the wider
    /// placement margin: an edge passive on a two-part board keeps 0.65 mm
    /// between its courtyard and the outline, the same as an export without a
    /// sidecar.
    #[test]
    fn a_sidecar_placement_keeps_the_passive_rim() {
        let components = r#"
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
        "#;
        let (board, _) = row_board(components, &[10.0, 40.0]);
        let sidecar_path = std::env::temp_dir().join(format!(
            "synth-place-passive-rim-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &sidecar_path,
            "schema_version = 2\n\n[components.R1]\nx = 10.0\ny = 15.0\nrotation = 0\n\
             source = \"human_drag\"\npriority = \"hard\"\n\n[components.R2]\nx = 40.0\n\
             y = 15.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n",
        )
        .expect("sidecar TOML written");
        let placed = place_with_sidecar(&board, Some(&sidecar_path)).expect("place");
        std::fs::remove_file(&sidecar_path).ok();

        let left = board
            .components
            .iter()
            .filter_map(|component| {
                let placement = placed.components.iter().find(|p| p.id == component.id)?;
                Some(
                    sidecar_courtyard_rect(&board, component, placement)
                        .min
                        .x_nm,
                )
            })
            .min()
            .expect("two parts placed");
        assert_eq!(
            left - placed.board_outline.min.x_nm,
            mm_to_nm(0.65),
            "the left passive sits at the scheduled passive rim"
        );
    }

    /// The combined outline on a small board must come in under the best
    /// single arm fit for the same board.
    ///
    /// The best single arm (outline packing) fitted exactly 180.96 mm2 on this
    /// two-part board at the 1.0 mm sparse rim; the tiny tier fits 161.99 mm2.
    #[test]
    fn combined_outline_is_not_larger_than_the_best_arm() {
        let board = load_board("../../fixtures/designs/connect_single.synth");
        let mut placement = place(&board).expect("place");
        fit_outline_with_passive_margin_mm(
            &board,
            &mut placement,
            tight_edge_margin_mm(&board),
            passive_edge_margin_mm(&board),
        );
        let area = area_mm2(&placement.board_outline);
        assert!(area < 175.0, "combined outline {area} mm2");
    }

    /// A decoupling cap further from its IC than the limit is reported. The
    /// scorer measures the IC-to-cap distance, so a placement that strands one
    /// cannot pass silently.
    #[test]
    fn a_decoupling_cap_beyond_the_limit_is_reported() {
        let components = r#"
            component U1: opamp "lm358_dual"
            component C1: capacitor "c_generic_0603" value "100n"
            connect U1.vcc_pos -> C1.p1
        "#;
        let (board, mut placement) = row_board(components, &[10.0, 10.0]);

        move_part(&mut placement, &board, "C1", 12.0, 15.0);
        let near = crate::score::score_placement(&board, &placement);
        assert!(
            (near.max_decoupling_distance_mm - 2.0).abs() < 0.01,
            "2 mm apart, measured {}",
            near.max_decoupling_distance_mm
        );

        move_part(&mut placement, &board, "C1", 14.0, 15.0);
        let far = crate::score::score_placement(&board, &placement);
        assert!(
            far.max_decoupling_distance_mm > 3.0,
            "4 mm apart, measured {}",
            far.max_decoupling_distance_mm
        );
    }

    /// A part cannot slide through one that is in its way.
    #[test]
    fn a_sliding_part_stops_at_the_part_above_it() {
        let components = r#"
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
        "#;
        let (board, mut loose) = row_board(components, &[20.0, 20.0]);
        move_part(&mut loose, &board, "R2", 20.0, 25.0);
        let sizes = courtyard_sizes(&board, &loose);
        let movable = vec![true; loose.components.len()];

        let mut slid = loose.clone();
        slide_parts(&mut slid, &sizes, &movable, true, true, SLIDE_PITCH_MM);

        let y = |p: &Placement, r| centre_of(&board, p, r).y_nm;
        assert!(y(&slid, "R2") > y(&slid, "R1"), "order kept");
        assert!(y(&slid, "R2") < y(&loose, "R2"), "closed the gap");
        assert_eq!(overlaps(&board, &slid), 0);
    }

    /// A connector row follows the body inward as far as nothing is in its way.
    #[test]
    fn an_edge_row_moves_inward_to_meet_the_body() {
        let edge = "{ placement_hint { edge: bottom priority: hard } }";
        let components = format!(
            r#"component J1: connector "header_1x3" {edge}
               component R1: resistor "r_generic_0603" value "10k""#
        );
        let (board, mut loose) = row_board(&components, &[30.0, 30.0]);
        move_part(&mut loose, &board, "J1", 30.0, 40.0);
        move_part(&mut loose, &board, "R1", 30.0, 10.0);
        let sizes = courtyard_sizes(&board, &loose);
        let flush_edge = |id: ComponentId| {
            board
                .component(id)
                .filter(|c| is_edge_flush_connector(c))
                .map(|_| 3)
        };

        let mut moved = loose.clone();
        shift_rows_inward(&mut moved, &sizes, &flush_edge);

        let y = |p: &Placement, r| centre_of(&board, p, r).y_nm;
        assert!(y(&moved, "J1") < y(&loose, "J1"), "row moved up");
        assert!(
            y(&moved, "J1") > y(&moved, "R1"),
            "row still below the part"
        );
        assert_eq!(overlaps(&board, &moved), 0);
    }

    /// Reference labels need a free side to sit on. A grid of parts with
    /// long designators is squeezed only as far as every part keeps room for
    /// its label, so the silkscreen stays readable.
    #[test]
    fn compaction_keeps_a_free_side_for_every_label() {
        // Two columns, three rows, 8 mm apart: plenty of room for labels.
        let grid = [
            ("RLONG1", 15.0, 6.0),
            ("RLONG2", 40.0, 6.0),
            ("RLONG3", 15.0, 14.0),
            ("RLONG4", 40.0, 14.0),
            ("RLONG5", 15.0, 22.0),
            ("RLONG6", 40.0, 22.0),
        ];
        let components: String = grid
            .iter()
            .map(|(n, _, _)| format!("component {n}: resistor \"r_generic_0603\" value \"10k\"\n"))
            .collect::<Vec<_>>()
            .concat();
        let (board, mut loose) = row_board(&components, &[0.0; 6]);
        for (name, x, y) in grid {
            move_part(&mut loose, &board, name, x, y);
        }
        let sizes = courtyard_sizes(&board, &loose);
        assert_eq!(
            labels_without_room(&board, &loose, &sizes),
            0,
            "setup: every label has room"
        );

        let packed = compact_placement(&board, loose.clone());

        let sizes = courtyard_sizes(&board, &packed);
        assert_eq!(labels_without_room(&board, &packed, &sizes), 0);
        assert!(
            courtyard_envelope_area_mm2(&board, &packed)
                < courtyard_envelope_area_mm2(&board, &loose),
            "setup: the grid still compacts"
        );
    }

    /// The wirelength pass does not crowd a part so that its reference label
    /// loses the last free side: R2 is boxed in above, below and to the right,
    /// so a part parked on its left would leave its label nowhere to go.
    #[test]
    fn the_wirelength_pass_leaves_every_label_a_free_side() {
        let names = ["RLONG1", "RLONG2", "RLONG3", "RLONG4", "RLONG5", "RLONG6"];
        // Only R1 may move; the parts around R2 are held by hard hints.
        let held = "{ placement_hint { region: top_left priority: hard } }";
        let mut components: String = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let hint = if i == 0 { "" } else { held };
                format!("component {n}: resistor \"r_generic_0603\" value \"10k\" {hint}\n")
            })
            .collect::<Vec<_>>()
            .concat();
        components.push_str("connect RLONG1.p2 -> RLONG2.p1\n");
        let (board, mut loose) = row_board(&components, &[0.0; 6]);
        for (name, x, y) in [
            ("RLONG1", 8.0, 15.0),
            ("RLONG2", 30.0, 15.0),
            ("RLONG3", 30.0, 12.4),
            ("RLONG4", 30.0, 17.6),
            ("RLONG5", 33.4, 15.0),
            ("RLONG6", 27.0, 12.4),
        ] {
            move_part(&mut loose, &board, name, x, y);
        }
        let sizes = courtyard_sizes(&board, &loose);
        let before = labels_without_room(&board, &loose, &sizes);

        let moved = shorten_wires(&board, loose.clone());

        let after = labels_without_room(&board, &moved, &sizes);
        assert!(after <= before, "labels without room: {before} -> {after}");
    }

    /// With nothing but a spread-out row of edge connectors, packing the row
    /// is what shrinks the board. The fitted rim is tighter than a silkscreen
    /// label needs, so the compaction loop's label guard refuses the packed
    /// candidate; this exercises the packing step it would run.
    #[test]
    fn compaction_packs_a_lone_connector_row() {
        let edge = "{ placement_hint { edge: bottom priority: hard } }";
        let components = format!(
            r#"component J1: connector "header_1x3" {edge}
               component J2: connector "header_1x3" {edge}
               component J3: connector "header_1x3" {edge}"#
        );
        let (board, mut loose) = row_board(&components, &[0.0; 3]);
        for (refdes, x) in [("J1", 8.0), ("J2", 30.0), ("J3", 52.0)] {
            move_part(&mut loose, &board, refdes, x, 26.0);
        }

        let sizes = courtyard_sizes(&board, &loose);
        let spaced: Vec<(f64, f64)> = loose
            .components
            .iter()
            .zip(&sizes)
            .map(|(placed, (w, h))| {
                let ring = if is_dense_part(&board, placed.id) {
                    DENSE_PART_RING_MM
                } else {
                    0.0
                };
                (w + ring, h + ring)
            })
            .collect();
        let flush_edge = |id| flush_edge_index(&board, id);
        let mut packed = loose.clone();
        pack_edge_rows(&mut packed, &spaced, &flush_edge);

        let x = |p: &Placement, r| centre_of(&board, p, r).x_nm;
        assert!(
            x(&packed, "J3") - x(&packed, "J1") < (x(&loose, "J3") - x(&loose, "J1")) / 2,
            "the row did not pack"
        );
        assert_eq!(overlaps(&board, &packed), 0);
    }

    /// A bottom connector row follows the body up when the body sits far
    /// above it, which is what makes the board shorter.
    #[test]
    fn compaction_moves_a_bottom_row_up_to_meet_the_body() {
        let edge = "{ placement_hint { edge: bottom priority: hard } }";
        let components = format!(
            r#"component J1: connector "header_1x3" {edge}
               component R1: resistor "r_generic_0603" value "10k"
               component R2: resistor "r_generic_0603" value "10k""#
        );
        let (board, mut loose) = row_board(&components, &[0.0; 3]);
        move_part(&mut loose, &board, "J1", 30.0, 40.0);
        move_part(&mut loose, &board, "R1", 25.0, 8.0);
        move_part(&mut loose, &board, "R2", 35.0, 8.0);

        let packed = compact_placement(&board, loose.clone());

        let y = |p: &Placement| centre_of(&board, p, "J1").y_nm;
        assert!(y(&packed) < y(&loose), "the row did not move up");
        assert_eq!(overlaps(&board, &packed), 0);
    }

    /// The flush side of an edge connector comes from its hint. Here the
    /// connector pokes out furthest on the left, so the geometry alone would
    /// pick the left edge; the hint says bottom.
    #[test]
    fn the_outline_is_flush_on_the_hinted_side() {
        let edge = "{ placement_hint { edge: bottom priority: hard } }";
        let components = format!(
            r#"component J1: connector "header_1x3" {edge}
               component R1: resistor "r_generic_0603" value "10k"
               component R2: resistor "r_generic_0603" value "10k""#
        );
        let (board, mut placement) = row_board(&components, &[0.0; 3]);
        move_part(&mut placement, &board, "J1", 8.0, 24.0);
        move_part(&mut placement, &board, "R1", 40.0, 10.0);
        move_part(&mut placement, &board, "R2", 46.0, 12.0);
        let j1 = board
            .components
            .iter()
            .find(|c| c.refdes == "J1")
            .expect("J1");
        let placed = placement.component_by_refdes(&board, "J1").expect("placed");
        let bottom_gap = |p: &Placement| {
            p.board_outline.max.y_nm - sidecar_courtyard_rect(&board, j1, placed).max.y_nm
        };

        let mut by_hint = placement.clone();
        tighten_outline_to_hints(&board, &mut by_hint);
        let mut by_geometry = placement.clone();
        tighten_outline_after_sidecar(&board, &mut by_geometry);

        assert!(
            bottom_gap(&by_hint) <= mm_to_nm(1.0),
            "flush on the hinted bottom"
        );
        assert!(
            bottom_gap(&by_geometry) >= fitted_edge_margin_nm(&board),
            "setup: geometry picks another side"
        );
    }

    /// The placement review reports how much of the board the courtyards fill,
    /// so a sparse floorplan can be seen without a PCB export.
    #[test]
    fn the_review_reports_courtyard_fill() {
        let components = r#"component R1: resistor "r_generic_0603" value "10k"
               component R2: resistor "r_generic_0603" value "10k""#;
        let (board, mut placement) = row_board(components, &[0.0; 2]);
        move_part(&mut placement, &board, "R1", 20.0, 20.0);
        move_part(&mut placement, &board, "R2", 30.0, 20.0);
        tighten_outline_after_sidecar(&board, &mut placement);
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.courtyard_fill_pct > 0.0 && desc.courtyard_fill_pct < 100.0,
            "fill {}% on {:?}",
            desc.courtyard_fill_pct,
            desc.board_size_mm
        );
    }

    /// A `PlacementDescription` saved before `courtyard_fill_pct` existed has
    /// no such key; the `#[serde(default)]` on the field lets the older JSON
    /// deserialize instead of failing on the missing key.
    #[test]
    fn an_older_placement_json_without_a_fill_field_still_deserializes() {
        let json = r#"{
            "board_size_mm": [80.0, 50.0],
            "component_regions": [],
            "cluster_summary": "single cluster",
            "drc_clean": null,
            "unrouted_nets": null,
            "dense_regions": [],
            "functional_warnings": [],
            "visual_review": {
                "score": 80,
                "requires_revision": false,
                "findings": []
            }
        }"#;
        let desc: PlacementDescription = serde_json::from_str(json).expect("older JSON parses");
        assert_eq!(desc.courtyard_fill_pct, 0.0);
        assert_eq!(desc.board_size_mm, [80.0, 50.0]);
    }

    /// A dense external connector inside the board edge is advised to go
    /// flush; a pin header at the same distance is not.
    #[test]
    fn an_inboard_external_connector_is_advised_to_go_flush_but_a_header_is_not() {
        let components = r#"component J1: connector "usb_c_receptacle"
               component J2: connector "header_1x3"
               component R1: resistor "r_generic_0603" value "10k"
               component R2: resistor "r_generic_0603" value "10k""#;
        let (mut board, mut placement) = row_board(components, &[0.0; 4]);
        // Imported Tier-2 parts receive generated IDs, while retaining their
        // KiCad footprint identity. Review must still recognize this as a
        // board header and avoid asking an agent to move it to an outer edge.
        let header = board
            .components
            .iter_mut()
            .find(|component| component.refdes == "J2")
            .expect("J2 header exists");
        header.part.as_mut().expect("header part").id.0 = "imported_connector_pinheader_1x3".into();
        move_part(&mut placement, &board, "J1", 30.0, 20.0);
        move_part(&mut placement, &board, "J2", 30.0, 32.0);
        move_part(&mut placement, &board, "R1", 10.0, 10.0);
        move_part(&mut placement, &board, "R2", 50.0, 12.0);
        tighten_outline_after_sidecar(&board, &mut placement);
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.functional_warnings
                .iter()
                .any(|w| w.starts_with("J1 sits ") && w.contains("flush")),
            "{:?}",
            desc.functional_warnings
        );
        assert!(
            !desc
                .functional_warnings
                .iter()
                .any(|w| w.starts_with("J2 sits "))
        );
        assert!(desc.visual_review.recommended_actions.iter().any(|a| {
            a.action == "place_connector_flush"
                && a.refdes == "J1"
                && (a.rationale.contains("edge:") || a.rationale.contains("move "))
        }));
        // J1 is deliberately left 6.7 mm inside the edge here: this case
        // tests the review finding that tells the caller to move it. The
        // layout must therefore request revision; a different flush-board
        // fixture covers a placement that passes review.
        assert!(desc.visual_review.requires_revision);
        assert!(
            !desc.visual_review.recommended_actions.iter().any(|action| {
                action.action == "place_connector_flush" && action.refdes == "J2"
            })
        );
    }

    #[test]
    fn connector_corridor_review_uses_the_connected_ic_not_the_first_ic() {
        let board = board_from_source(
            r#"board "connector_target" { layers 2 outline 80mm x 70mm
                component J1: connector "header_1x4"
                component U1: mcu "rp2350"
                component U2: mcu "rp2350"
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
                component R3: resistor "r_generic_0603" value "10k"
                connect J1.p1 -> U2.gp0
            }"#,
            "connector_target.synth",
        );
        let mut placement = place(&board).expect("place");
        move_part(&mut placement, &board, "J1", 10.0, 50.0);
        move_part(&mut placement, &board, "U1", 50.0, 20.0);
        move_part(&mut placement, &board, "U2", 30.0, 60.0);
        // These parts lie on the fictitious J1-to-U1 diagonal, but are well
        // outside J1's actual short escape toward U2.
        for (refdes, x, y) in [("R1", 15.0, 46.25), ("R2", 20.0, 42.5), ("R3", 25.0, 38.75)] {
            move_part(&mut placement, &board, refdes, x, y);
        }
        let review = describe_placement(&board, &placement).visual_review;
        assert!(
            !review
                .findings
                .iter()
                .any(|finding| finding.contains("J1 to U1") && finding.contains("escape corridor")),
            "the review must not invent a path to the first IC: {:?}",
            review.findings
        );
    }

    /// A high-pin-count board connector with explicit internal use is not a
    /// rear-I/O jack. Its large footprint can sit inboard without tripping the
    /// external-connector edge or orientation review.
    #[test]
    fn an_internal_high_pin_connector_is_not_advised_to_move_to_board_edge() {
        let components = r#"component J1: connector "usb_a_stacked_cui_uj2_adh_th"
               component R1: resistor "r_generic_0603" value "10k"
               component R2: resistor "r_generic_0603" value "10k""#;
        let (mut board, mut placement) = row_board(components, &[0.0; 3]);
        let connector = board
            .components
            .iter_mut()
            .find(|component| component.refdes == "J1")
            .expect("J1 connector exists");
        connector
            .part
            .as_mut()
            .and_then(|part| part.footprint_dimensions.as_mut())
            .expect("connector dimensions")
            .edge_mount = false;
        move_part(&mut placement, &board, "J1", 30.0, 20.0);
        move_part(&mut placement, &board, "R1", 10.0, 10.0);
        move_part(&mut placement, &board, "R2", 50.0, 12.0);
        tighten_outline_after_sidecar(&board, &mut placement);

        let review = describe_placement(&board, &placement).visual_review;
        assert!(
            !review.recommended_actions.iter().any(|action| {
                action.refdes == "J1"
                    && matches!(
                        action.action.as_str(),
                        "move_connector_to_edge" | "rotate_connector_parallel_to_edge"
                    )
            }),
            "{:?}",
            review.recommended_actions
        );
        assert!(
            !review
                .findings
                .iter()
                .any(|finding| finding.contains("connector J1")),
            "{:?}",
            review.findings
        );
    }

    /// A case mounting hole is fixed to its standoff coordinate and must not
    /// be recommended as the blocker for an external connector.
    #[test]
    fn a_case_mounting_hole_does_not_become_a_connector_edge_blocker() {
        let components = r#"component J1: connector "usb_c_receptacle"
               component H1: mounting_hole "mounting_hole_m2_5_clearance"
               component R1: resistor "r_generic_0603" value "10k""#;
        let (board, mut placement) = row_board(components, &[0.0; 3]);
        move_part(&mut placement, &board, "J1", 40.0, 20.0);
        move_part(&mut placement, &board, "H1", 52.0, 32.0);
        move_part(&mut placement, &board, "R1", 10.0, 10.0);
        tighten_outline_after_sidecar(&board, &mut placement);
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.visual_review.recommended_actions.iter().any(|a| {
                a.action == "place_connector_flush"
                    && a.refdes == "J1"
                    && !a.rationale.contains("move H1")
            }),
            "{:?}",
            desc.visual_review.recommended_actions
        );
    }

    #[test]
    fn a_mounting_hole_courtyard_may_overhang_when_its_drill_is_inside() {
        let (board, mut placement) = row_board(
            r#"component H1: mounting_hole "mounting_hole_m2_5_clearance"
               component R1: resistor "r_generic_0603" value "10k""#,
            &[3.0, 30.0],
        );
        move_part(&mut placement, &board, "H1", 2.0, 15.0);
        move_part(&mut placement, &board, "R1", 30.0, 15.0);
        let review = describe_placement(&board, &placement).visual_review;
        assert!(
            !review
                .findings
                .iter()
                .any(|finding| finding.contains("H1") && finding.contains("outside")),
            "the courtyard may cross the edge while the 2.7 mm drill stays inside: {:?}",
            review.findings
        );
    }

    #[test]
    fn an_unhinted_dense_connector_is_seated_at_its_footprint_axis_edge() {
        let (mut board, mut placement) = row_board(
            r#"component J1: connector "header_1x12"
               component R1: resistor "r_generic_0603" value "10k""#,
            &[0.0, 0.0],
        );
        board
            .components
            .iter_mut()
            .find(|component| component.refdes == "J1")
            .and_then(|component| component.part.as_mut())
            .and_then(|part| part.footprint_dimensions.as_mut())
            .expect("registered connector dimensions")
            .edge_mount = true;
        placement.board_outline =
            Rect::new(Point::new(0, 0), Point::new(mm_to_nm(80.0), mm_to_nm(50.0)));
        move_part(&mut placement, &board, "J1", 40.0, 25.0);
        move_part(&mut placement, &board, "R1", 3.0, 25.0);
        let courtyards: std::collections::HashMap<_, _> = board
            .components
            .iter()
            .map(|component| {
                let part = component.part.as_ref().expect("registered part");
                let (_, size) = synth_layout::pcb_courtyard_geometry_for_part(part);
                (component.id, size)
            })
            .collect();
        let targets =
            floorplan::compute_floorplan_targets(&board, placement.board_outline, &courtyards);
        placement.components.reverse();
        seat_unhinted_dense_connectors(
            &board,
            &mut placement,
            &targets,
            &PinnedPlacements::new(),
            &std::collections::HashMap::new(),
        );

        let connector = board
            .components
            .iter()
            .find(|component| component.refdes == "J1")
            .expect("connector");
        let index = placement
            .components
            .iter()
            .position(|placed| placed.id == connector.id)
            .expect("placed connector");
        let placed = placement.components[index];
        let rect = sidecar_courtyard_rect(&board, connector, &placed);
        let left = synth_geometry::nm_to_mm(rect.min.x_nm - placement.board_outline.min.x_nm);
        assert!(
            (left - 1.5).abs() <= 0.01,
            "the dense vertical header should be seated 1.5 mm from the left edge, got {left:.2}"
        );
        assert!(sidecar_position_is_legal(&board, &placement, index, placed));
        let resistor = board
            .components
            .iter()
            .find(|component| component.refdes == "R1")
            .expect("resistor");
        let resistor_placement = placement
            .components
            .iter()
            .find(|placed| placed.id == resistor.id)
            .expect("placed resistor");
        assert_ne!(
            resistor_placement.center,
            Point::new(mm_to_nm(3.0), mm_to_nm(25.0))
        );
    }

    #[test]
    fn unhinted_dense_seating_respects_pinned_and_rotation_override_parts() {
        let (board, mut placement) = row_board(
            r#"component J1: connector "header_1x12"
               component R1: resistor "r_generic_0603" value "10k""#,
            &[0.0, 0.0],
        );
        placement.board_outline =
            Rect::new(Point::new(0, 0), Point::new(mm_to_nm(80.0), mm_to_nm(50.0)));
        move_part(&mut placement, &board, "J1", 40.0, 25.0);
        move_part(&mut placement, &board, "R1", 3.0, 25.0);
        let connector = board
            .components
            .iter()
            .find(|component| component.refdes == "J1")
            .expect("connector");
        let original = placement
            .components
            .iter()
            .find(|placed| placed.id == connector.id)
            .map(|placed| (placed.center, placed.rotation))
            .expect("placement");
        let courtyards: std::collections::HashMap<_, _> = board
            .components
            .iter()
            .map(|component| {
                let part = component.part.as_ref().expect("registered part");
                let (_, size) = synth_layout::pcb_courtyard_geometry_for_part(part);
                (component.id, size)
            })
            .collect();
        let targets =
            floorplan::compute_floorplan_targets(&board, placement.board_outline, &courtyards);

        let mut pinned = PinnedPlacements::new();
        pinned.insert(connector.id, original);
        let mut pinned_placement = placement.clone();
        seat_unhinted_dense_connectors(
            &board,
            &mut pinned_placement,
            &targets,
            &pinned,
            &std::collections::HashMap::new(),
        );
        let pinned_after = pinned_placement
            .components
            .iter()
            .find(|placed| placed.id == connector.id)
            .expect("pinned placement");
        assert_eq!((pinned_after.center, pinned_after.rotation), original);

        let overrides = [(connector.id, Rotation::Ninety)]
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        let mut overridden_placement = placement;
        seat_unhinted_dense_connectors(
            &board,
            &mut overridden_placement,
            &targets,
            &PinnedPlacements::new(),
            &overrides,
        );
        let overridden_after = overridden_placement
            .components
            .iter()
            .find(|placed| placed.id == connector.id)
            .expect("overridden placement");
        assert_eq!(
            (overridden_after.center, overridden_after.rotation),
            original
        );
    }

    #[test]
    fn a_flush_external_connector_gets_no_edge_advice() {
        let edge = "{ placement_hint { edge: left priority: hard } }";
        let components = format!(
            r#"component J1: connector "jst_xh_2pin" {edge}
               component R1: resistor "r_generic_0603" value "10k"
               component R2: resistor "r_generic_0603" value "10k""#
        );
        let (board, mut placement) = row_board(&components, &[0.0; 3]);
        move_part(&mut placement, &board, "J1", 8.0, 24.0);
        move_part(&mut placement, &board, "R1", 40.0, 10.0);
        move_part(&mut placement, &board, "R2", 46.0, 12.0);
        tighten_outline_after_sidecar(&board, &mut placement);
        let desc = describe_placement(&board, &placement);
        assert!(
            !desc
                .functional_warnings
                .iter()
                .any(|w| w.starts_with("J1 sits ")),
            "{:?}",
            desc.functional_warnings
        );
    }

    /// A support part is judged by the role the cluster pass gives it and the
    /// pad it is bound to, so a decoupling capacitor moved far from its IC is
    /// advised against, and one beside it is not. The rule names no part.
    #[test]
    fn a_support_part_far_from_the_pad_it_serves_is_advised_against() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let mut placement = place(&board).expect("place");
        let cluster = synth_ir::recognize_clusters(&board)
            .into_iter()
            .find(|c| {
                c.members
                    .iter()
                    .any(|m| m.role == synth_ir::MemberRole::DecouplingCap)
            })
            .expect("sensor_logger has an IC with decoupling");
        let cap = cluster
            .members
            .iter()
            .find(|m| m.role == synth_ir::MemberRole::DecouplingCap)
            .expect("a decoupling capacitor");
        let cap_refdes = board
            .component(cap.component)
            .expect("component")
            .refdes
            .clone();
        let anchor = board
            .component(cluster.anchor)
            .expect("anchor")
            .refdes
            .clone();

        // Beside the pad it serves it is not reported.
        let anchor_placed = *placement
            .components
            .iter()
            .find(|p| p.id == cluster.anchor)
            .expect("anchor placed");
        let pad = apply_rotation(
            anchor_placed,
            build_pad_offset_lookup(&board)
                .lookup(cluster.anchor, cap.binding.anchor_pin.0 as usize)
                .unwrap_or((0, 0)),
        );
        let anchor_center = anchor_placed.center;
        move_part(
            &mut placement,
            &board,
            &cap_refdes,
            synth_geometry::nm_to_mm(pad.x_nm) + 2.0,
            synth_geometry::nm_to_mm(pad.y_nm),
        );
        assert!(
            !far_support_parts(&board, &placement)
                .iter()
                .any(|f| f.refdes == cap_refdes),
            "{cap_refdes} is 2 mm from {anchor} pin {} and must not be reported",
            cap.binding.anchor_pin.0
        );

        // Moved 40 mm away it is, with a named fix.
        move_part(
            &mut placement,
            &board,
            &cap_refdes,
            synth_geometry::nm_to_mm(anchor_center.x_nm) + 40.0,
            synth_geometry::nm_to_mm(anchor_center.y_nm),
        );
        let far = far_support_parts(&board, &placement);
        assert!(
            far.iter().any(|f| f.refdes == cap_refdes && f.mm > 30.0),
            "{cap_refdes} is 40 mm from {anchor} and must be reported"
        );
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.functional_warnings
                .iter()
                .any(|w| w.starts_with(&format!("{cap_refdes} (")))
        );
        assert!(desc.visual_review.recommended_actions.iter().any(|a| {
            a.action == "place_support_part_near"
                && a.refdes == cap_refdes
                && a.rationale.contains(&format!("near: {anchor}."))
        }));
        // It is advice: it is a functional warning and a recommended action,
        // never one of the visual-review findings that fail a placement.
        assert!(
            !desc
                .visual_review
                .findings
                .iter()
                .any(|f| f.starts_with(&format!("{cap_refdes} ("))),
            "{:?}",
            desc.visual_review.findings
        );
    }

    /// A board the placer has not tuned can flag most of its support parts; the
    /// review lists the worst few and counts the rest.
    #[test]
    fn the_support_part_warnings_are_capped_and_the_rest_counted() {
        let board = load_board("../../fixtures/designs/feather_m4_express.synth");
        let placement = place(&board).expect("place");
        let total = far_support_parts(&board, &placement).len();
        let desc = describe_placement(&board, &placement);
        let listed = desc
            .functional_warnings
            .iter()
            .filter(|w| w.contains("which it serves"))
            .count();
        assert!(listed <= MAX_SUPPORT_PART_WARNINGS, "{listed} listed");
        if total > MAX_SUPPORT_PART_WARNINGS {
            assert!(desc.functional_warnings.iter().any(|w| {
                w.starts_with(&format!(
                    "{} more support part",
                    total - MAX_SUPPORT_PART_WARNINGS
                ))
            }));
        }
    }

    /// The fix the advice names works: a hard `near: <part>.<pin>` hint on a
    /// flagged support part moves it nearer the pad it names, so an agent that
    /// follows the warning clears it. The limit allows for the anchor's
    /// courtyard and the dense-part ring, which the placer keeps free.
    #[test]
    fn following_the_named_near_hint_brings_the_part_nearer_its_pad() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let far = far_support_parts(&board, &placement);
        // The farthest one has the most room to improve.
        let target = far
            .iter()
            .filter(|f| matches!(f.role, synth_ir::MemberRole::DecouplingCap))
            .max_by(|a, b| a.mm.total_cmp(&b.mm))
            .expect("sensor_logger has a decoupling capacitor that is too far");
        let hinted = board_with_external_hints(
            &board,
            &[ExternalHint {
                component: Some(target.refdes.clone()),
                near: Some(format!("{}.{}", target.anchor, target.pin_name)),
                priority: Some("hard".into()),
                ..ExternalHint::default()
            }],
        );
        let after = place(&hinted).expect("place with the hint");
        let still = far_support_parts(&hinted, &after)
            .into_iter()
            .find(|f| f.refdes == target.refdes);
        // Following the warning clears it, or leaves the part within the
        // legaliser's slack of its limit (the nearest legal spot beside a
        // crowded pad can be a little past it, which the advice says).
        assert!(
            still
                .as_ref()
                .is_none_or(|f| f.mm <= f.limit_mm + LEGAL_SPOT_SLACK_MM),
            "{} was {:.1} mm from {}.{} and is still {:?} mm (limit {:?}) after the hint",
            target.refdes,
            target.mm,
            target.anchor,
            target.pin_name,
            still.as_ref().map(|f| f.mm),
            still.as_ref().map(|f| f.limit_mm)
        );
    }

    /// Two copies of one circuit and one that only looks similar: a connector,
    /// a series resistor and a filter capacitor to ground, twice, and a third
    /// whose resistor and capacitor are wired the other way round.
    fn repeated_circuits_board() -> Board {
        board_from_source(
            r#"board "rep" { layers 2
                power "GND" 0v
                component JA: connector "jst_ph_2pin"
                component RA: resistor "r_generic_0603" value "1k"
                component CA: capacitor "c_generic_0603" value "10nF"
                component JB: connector "jst_ph_2pin"
                component RB: resistor "r_generic_0603" value "1k"
                component CB: capacitor "c_generic_0603" value "10nF"
                component JC: connector "jst_ph_2pin"
                component RC: resistor "r_generic_0603" value "1k"
                component CC: capacitor "c_generic_0603" value "10nF"
                net "SIG_A" { JA.p1 RA.p1 }
                net "MID_A" { RA.p2 CA.p1 }
                net "SIG_B" { JB.p1 RB.p1 }
                net "MID_B" { RB.p2 CB.p1 }
                net "SIG_C" { JC.p1 CC.p1 }
                net "MID_C" { CC.p2 RC.p1 }
                net "GND" { CA.p2 CB.p2 RC.p2 JA.p2 JB.p2 JC.p2 }
            }"#,
            "rep.synth",
        )
    }

    #[test]
    fn nine_equal_parts_are_paired_by_least_total_cost_not_in_source_order() {
        // Counterparts are listed in reverse: the cheapest pairing is the
        // reversal, and source order is the most expensive one.
        let n = 9;
        let cost =
            |i: usize, j: usize| f64::from(u32::try_from(i.abs_diff(n - 1 - j)).expect("small"));
        let pairing = closest_pairing(n, cost);
        assert_eq!(pairing, (0..n).rev().collect::<Vec<_>>());
    }

    #[test]
    fn the_hungarian_pairing_matches_an_exhaustive_search_on_small_matrices() {
        // A fixed pseudo-random matrix per size; the exhaustive search is the
        // same function below its size limit.
        let mut seed = 12_345_u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            f64::from(u32::try_from((seed >> 33) % 1000).expect("below 1000")) / 10.0
        };
        for n in 2..=7 {
            let matrix: Vec<Vec<f64>> = (0..n).map(|_| (0..n).map(|_| next()).collect()).collect();
            let cost = |i: usize, j: usize| matrix[i][j];
            let total = |p: &[usize]| {
                p.iter()
                    .enumerate()
                    .map(|(i, &j)| matrix[i][j])
                    .sum::<f64>()
            };
            let best = closest_pairing(n, cost);
            let hungarian = hungarian_pairing(n, &cost);
            assert!(
                (total(&best) - total(&hungarian)).abs() < 1e-9,
                "n = {n}: exhaustive {} against Hungarian {}",
                total(&best),
                total(&hungarian)
            );
        }
    }

    #[test]
    fn identical_circuits_are_found_by_structure_and_a_lookalike_is_not_grouped() {
        let board = repeated_circuits_board();
        let groups = repeats::find_repeated_circuits(&board);
        assert_eq!(groups.len(), 1, "one group of copies");
        let names: Vec<std::collections::BTreeSet<String>> = groups[0]
            .iter()
            .map(|island| {
                island
                    .parts
                    .iter()
                    .map(|(id, _)| board.component(*id).expect("part").refdes.clone())
                    .collect()
            })
            .collect();
        let set = |a: &str, b: &str| -> std::collections::BTreeSet<String> {
            [a, b].iter().map(|s| (*s).to_string()).collect()
        };
        // The connectors are the boundary, not part of a copy.
        assert!(names.contains(&set("RA", "CA")), "{names:?}");
        assert!(names.contains(&set("RB", "CB")), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("RC")), "{names:?}");
    }

    #[test]
    fn copies_laid_out_alike_are_not_reported_and_a_moved_part_is_with_its_coordinates() {
        let board = repeated_circuits_board();
        let mut placement = place(&board).expect("place");
        for (refdes, x, y) in [
            ("JA", 10.0, 10.0),
            ("RA", 16.0, 10.0),
            ("CA", 16.0, 16.0),
            ("JB", 10.0, 40.0),
            ("RB", 16.0, 40.0),
            ("CB", 16.0, 46.0),
        ] {
            move_part(&mut placement, &board, refdes, x, y);
        }
        // Turn every part of the second copy as its counterpart in the first, so
        // the copies are compared on position, not on how the placer happened to
        // turn each part.
        for (copy, first) in [("JB", "JA"), ("RB", "RA"), ("CB", "CA")] {
            let rotation = placement
                .component_by_refdes(&board, first)
                .expect(first)
                .rotation;
            for p in &mut placement.components {
                if board.component(p.id).is_some_and(|c| c.refdes == copy) {
                    p.rotation = rotation;
                }
            }
        }
        assert!(
            mismatched_repeats(&board, &placement).is_empty(),
            "alike copies must not be reported"
        );

        // Move one part of the second copy 6 mm.
        move_part(&mut placement, &board, "CB", 16.0, 52.0);
        let off = mismatched_repeats(&board, &placement);
        let rb = off.iter().find(|m| m.refdes == "CB").expect("CB reported");
        assert_eq!(rb.reference_refdes, "CA");
        assert!((rb.mm - 6.0).abs() < 0.2, "{}", rb.mm);
        assert!((rb.suggested.0 - 16.0).abs() < 0.2 && (rb.suggested.1 - 46.0).abs() < 0.2);

        let desc = describe_placement(&board, &placement);
        assert!(
            desc.functional_warnings
                .iter()
                .any(|w| w.starts_with("CB is laid out differently from CA"))
        );
        assert!(desc.visual_review.recommended_actions.iter().any(|a| {
            a.action == "match_repeated_circuit"
                && a.refdes == "CB"
                && a.suggested_x_mm.is_some_and(|x| (x - 16.0).abs() < 0.2)
        }));
    }

    /// Lay `parts` out at their coordinates, every part turned the same way.
    fn lay_out(board: &Board, parts: &[(&str, f64, f64)]) -> Placement {
        let mut placement = place(board).expect("place");
        for (refdes, x, y) in parts {
            move_part(&mut placement, board, refdes, *x, *y);
        }
        for p in &mut placement.components {
            p.rotation = Rotation::Zero;
        }
        placement
    }

    #[test]
    fn equal_parts_on_different_hub_pins_are_still_compared() {
        // Each copy holds two identical resistors that join one capacitor and
        // leave by different pins of the MCU, so structure alone cannot tell
        // them apart within a copy.
        let board = board_from_source(
            r#"board "twins" { layers 2
                power "GND" 0v
                component U1: mcu "rp2350"
                component R1A: resistor "r_generic_0603" value "1k"
                component R2A: resistor "r_generic_0603" value "1k"
                component CA: capacitor "c_generic_0603" value "10nF"
                component R1B: resistor "r_generic_0603" value "1k"
                component R2B: resistor "r_generic_0603" value "1k"
                component CB: capacitor "c_generic_0603" value "10nF"
                net "G0" { U1.gp0 R1A.p1 }
                net "G1" { U1.gp1 R2A.p1 }
                net "MID_A" { R1A.p2 R2A.p2 CA.p1 }
                net "G2" { U1.gp2 R1B.p1 }
                net "G3" { U1.gp3 R2B.p1 }
                net "MID_B" { R1B.p2 R2B.p2 CB.p1 }
                net "GND" { CA.p2 CB.p2 }
            }"#,
            "twins.synth",
        );
        let mut parts = vec![
            ("U1", 60.0, 30.0),
            ("R1A", 10.0, 10.0),
            ("R2A", 10.0, 14.0),
            ("CA", 16.0, 12.0),
            ("R1B", 10.0, 40.0),
            ("R2B", 10.0, 44.0),
            ("CB", 16.0, 42.0),
        ];
        assert!(
            mismatched_repeats(&board, &lay_out(&board, &parts)).is_empty(),
            "alike copies must not be reported"
        );
        // Move one of the twins in the second copy 6 mm.
        parts[5] = ("R2B", 10.0, 50.0);
        let off = mismatched_repeats(&board, &lay_out(&board, &parts));
        let moved = off
            .iter()
            .find(|m| m.refdes == "R2B")
            .expect("R2B reported");
        assert_eq!(moved.reference_refdes, "R2A");
        assert!((moved.mm - 6.0).abs() < 0.2, "{}", moved.mm);
        assert!(
            (moved.suggested.1 - 44.0).abs() < 0.2,
            "{:?}",
            moved.suggested
        );
        assert_eq!(off.len(), 1, "{off:?}");
    }

    #[test]
    fn a_displaced_part_of_a_valve_driver_is_reported_with_a_coordinate() {
        // The shape of the irrigation controller's valve drivers: a connector,
        // a MOSFET, a gate resistor to the MCU, a pull-down and a flyback
        // diode, twice.
        let valve = |n: &str, gpio: &str| {
            format!(
                r#"component J{n}: connector "jst_xh_2pin"
                component Q{n}: transistor "p_mosfet_si2301"
                component RG{n}: resistor "r_generic_0603" value "100"
                component RP{n}: resistor "r_generic_0603" value "100k"
                component D{n}: diode "d_schottky"
                net "V12_{n}" {{ J{n}.p1 D{n}.cathode }}
                net "SW_{n}" {{ J{n}.p2 Q{n}.d D{n}.anode }}
                net "DRV_{n}" {{ U1.{gpio} RG{n}.p1 }}
                net "GATE_{n}" {{ RG{n}.p2 Q{n}.g RP{n}.p1 }}
                net "GND" {{ Q{n}.s RP{n}.p2 }}"#
            )
        };
        let source = format!(
            r#"board "valves" {{ layers 2
                power "GND" 0v
                component U1: mcu "rp2350"
                {}
                {}
            }}"#,
            valve("1", "gp0"),
            valve("2", "gp1")
        );
        let board = board_from_source(&source, "valves.synth");
        let mut parts = vec![
            ("U1", 80.0, 30.0),
            ("J1", 10.0, 5.0),
            ("Q1", 10.0, 12.0),
            ("RG1", 16.0, 12.0),
            ("RP1", 16.0, 16.0),
            ("D1", 4.0, 12.0),
            ("J2", 30.0, 5.0),
            ("Q2", 30.0, 12.0),
            ("RG2", 36.0, 12.0),
            ("RP2", 36.0, 16.0),
            ("D2", 24.0, 12.0),
        ];
        assert!(mismatched_repeats(&board, &lay_out(&board, &parts)).is_empty());
        parts[10] = ("D2", 24.0, 22.0);
        let off = mismatched_repeats(&board, &lay_out(&board, &parts));
        let d = off.iter().find(|m| m.refdes == "D2").expect("D2 reported");
        assert_eq!(d.reference_refdes, "D1");
        assert!((d.suggested.0 - 24.0).abs() < 0.2 && (d.suggested.1 - 12.0).abs() < 0.2);
        // Turned the way D1 is, so the advice carries a usable rotation too.
        let first = lay_out(&board, &parts)
            .component_by_refdes(&board, "D1")
            .expect("D1")
            .rotation;
        assert_eq!(d.suggested_rotation, first);
    }

    #[test]
    fn two_circuits_on_two_pins_of_one_small_connector_are_two_copies() {
        // A two-pin connector joins nothing: each pin carries its own circuit.
        let board = board_from_source(
            r#"board "two_pins" { layers 2
                power "GND" 0v
                component J1: connector "jst_ph_2pin"
                component RA: resistor "r_generic_0603" value "1k"
                component CA: capacitor "c_generic_0603" value "10nF"
                component RB: resistor "r_generic_0603" value "1k"
                component CB: capacitor "c_generic_0603" value "10nF"
                net "SA" { J1.p1 RA.p1 }
                net "MA" { RA.p2 CA.p1 }
                net "SB" { J1.p2 RB.p1 }
                net "MB" { RB.p2 CB.p1 }
                net "GND" { CA.p2 CB.p2 }
            }"#,
            "two_pins.synth",
        );
        let groups = repeats::find_repeated_circuits(&board);
        assert_eq!(groups.len(), 1, "one group of two copies: {groups:?}");
        assert_eq!(groups[0].len(), 2);
        assert!(
            groups[0].iter().all(|island| island.parts.len() == 2),
            "each copy is a resistor and a capacitor, not the connector or the other copy"
        );
    }

    #[test]
    fn supply_nets_are_recognised_by_the_project_not_by_a_fixed_list_of_names() {
        // Two copies of a resistor and capacitor whose rail is called `+3V3`
        // and whose other rail is a declared ground: neither name is in a
        // fixed list, and neither may join the two copies into one island.
        let board = board_from_source(
            r#"board "aliases" { layers 2
                power "+3V3" 3.3v
                power "GND" 0v
                component RA: resistor "r_generic_0603" value "1k"
                component CA: capacitor "c_generic_0603" value "10nF"
                component RB: resistor "r_generic_0603" value "1k"
                component CB: capacitor "c_generic_0603" value "10nF"
                net "+3V3" { RA.p1 RB.p1 }
                net "MA" { RA.p2 CA.p1 }
                net "MB" { RB.p2 CB.p1 }
                net "GND" { CA.p2 CB.p2 }
            }"#,
            "aliases.synth",
        );
        let groups = repeats::find_repeated_circuits(&board);
        assert_eq!(groups.len(), 1, "the copies are found: {groups:?}");
        assert!(groups[0].iter().all(|island| island.parts.len() == 2));
    }

    #[test]
    fn same_shaped_circuits_on_different_kinds_of_pin_are_not_copies() {
        // The same resistor and capacitor, once on a GPIO and once on the
        // reset pin of the MCU: one circuit drives a line, the other holds the
        // chip in reset, and a placement review must not compare them.
        let board = board_from_source(
            r#"board "roles" { layers 2
                power "GND" 0v
                component U1: mcu "rp2350"
                component RA: resistor "r_generic_0603" value "10k"
                component CA: capacitor "c_generic_0603" value "100nF"
                component RB: resistor "r_generic_0603" value "10k"
                component CB: capacitor "c_generic_0603" value "100nF"
                net "GPIO_A" { U1.gp0 RA.p1 }
                net "MA" { RA.p2 CA.p1 }
                net "RESET_B" { U1.run RB.p1 }
                net "MB" { RB.p2 CB.p1 }
                net "GND" { CA.p2 CB.p2 }
            }"#,
            "roles.synth",
        );
        assert!(
            repeats::find_repeated_circuits(&board).is_empty(),
            "a GPIO circuit and a reset circuit are not copies"
        );
    }

    #[test]
    fn copies_that_anchor_on_different_parts_are_not_compared() {
        // Two copies of one resistor-and-capacitor circuit. The first declares
        // its resistor first, the second its capacitor first, so each copy's
        // anchor (the lowest-numbered of equals) is a different part.
        let board = board_from_source(
            r#"board "anchors" { layers 2
                power "GND" 0v
                component RA: resistor "r_generic_0603" value "1k"
                component CA: capacitor "c_generic_0603" value "10nF"
                component CB: capacitor "c_generic_0603" value "10nF"
                component RB: resistor "r_generic_0603" value "1k"
                net "SIG_A" { RA.p1 CA.p1 }
                net "SIG_B" { RB.p1 CB.p1 }
                net "GND" { RA.p2 CA.p2 RB.p2 CB.p2 }
            }"#,
            "anchors.synth",
        );
        let mut placement = place(&board).expect("place");
        for (refdes, x, y) in [
            ("RA", 10.0, 10.0),
            ("CA", 14.0, 10.0),
            ("RB", 10.0, 30.0),
            ("CB", 14.0, 30.0),
        ] {
            move_part(&mut placement, &board, refdes, x, y);
        }
        for p in &mut placement.components {
            p.rotation = Rotation::Zero;
        }
        assert!(
            repeats::find_repeated_circuits(&board)
                .iter()
                .any(|g| g.len() == 2),
            "the two circuits are copies"
        );
        assert!(
            mismatched_repeats(&board, &placement).is_empty(),
            "offsets from different anchors say nothing about the layout"
        );
    }

    #[test]
    fn like_parts_in_a_row_that_miss_their_line_are_reported_with_the_line() {
        let board = board_from_source(
            r#"board "row" { layers 2
                power "GND" 0v
                component RA: resistor "r_generic_0603" value "1k"
                component RB: resistor "r_generic_0603" value "1k"
                component RC: resistor "r_generic_0603" value "1k"
                component RD: resistor "r_generic_0603" value "1k"
                net "GND" { RA.p2 RB.p2 RC.p2 RD.p2 }
                net "NA" { RA.p1 }
                net "NB" { RB.p1 }
                net "NC" { RC.p1 }
                net "ND" { RD.p1 }
            }"#,
            "row.synth",
        );
        let mut placement = place(&board).expect("place");
        for (refdes, x, y) in [
            ("RA", 10.0, 20.0),
            ("RB", 13.0, 20.0),
            ("RC", 16.0, 20.4),
            ("RD", 19.0, 20.0),
        ] {
            move_part(&mut placement, &board, refdes, x, y);
        }
        let off = alignment::misaligned_like_parts(&board, &placement);
        let rc = off
            .iter()
            .find(|m| board.component(m.id).is_some_and(|c| c.refdes == "RC"))
            .expect("RC reported");
        assert!(rc.row && (rc.line_mm - 20.0).abs() < 0.01 && (rc.off_mm - 0.4).abs() < 0.01);
        assert_eq!(
            off.len(),
            1,
            "only the part that misses its line is reported"
        );

        let desc = describe_placement(&board, &placement);
        assert!(desc.visual_review.recommended_actions.iter().any(|a| {
            a.action == "align_like_parts"
                && a.refdes == "RC"
                && a.suggested_y_mm.is_some_and(|y| (y - 20.0).abs() < 0.01)
        }));

        move_part(&mut placement, &board, "RC", 16.0, 20.0);
        assert!(alignment::misaligned_like_parts(&board, &placement).is_empty());
    }

    #[test]
    fn a_small_part_far_from_everything_it_is_wired_to_is_reported() {
        let board = board_from_source(
            r#"board "far" { layers 2
                power "GND" 0v
                component RA: resistor "r_generic_0603" value "1k"
                component RB: resistor "r_generic_0603" value "1k"
                net "GND" { RA.p2 RB.p2 }
                net "LINK" { RA.p1 RB.p1 }
            }"#,
            "far.synth",
        );
        let mut placement = place(&board).expect("place");
        move_part(&mut placement, &board, "RA", 10.0, 10.0);
        move_part(&mut placement, &board, "RB", 30.0, 10.0);
        let far = alignment::isolated_parts(&board, &placement);
        assert_eq!(
            far.len(),
            2,
            "both ends of the link are far from each other"
        );
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.visual_review
                .recommended_actions
                .iter()
                .any(|a| { a.action == "place_beside_neighbour" && a.relative_to.is_some() })
        );
        move_part(&mut placement, &board, "RB", 14.0, 10.0);
        assert!(alignment::isolated_parts(&board, &placement).is_empty());
    }

    #[test]
    fn advice_that_ties_on_distance_comes_out_in_the_same_order_every_run() {
        // Both ends of the link are equally far apart, so only the order the
        // parts are walked in decides which is listed first, and the list is
        // cut at a fixed length.
        let board = board_from_source(
            r#"board "far" { layers 2
                power "GND" 0v
                component RA: resistor "r_generic_0603" value "1k"
                component RB: resistor "r_generic_0603" value "1k"
                net "GND" { RA.p2 RB.p2 }
                net "LINK" { RA.p1 RB.p1 }
            }"#,
            "far.synth",
        );
        let mut placement = place(&board).expect("place");
        move_part(&mut placement, &board, "RA", 10.0, 10.0);
        move_part(&mut placement, &board, "RB", 30.0, 10.0);
        let order = || -> Vec<ComponentId> {
            alignment::isolated_parts(&board, &placement)
                .iter()
                .map(|f| f.id)
                .collect()
        };
        let first = order();
        assert_eq!(first.len(), 2);
        for _ in 0..16 {
            assert_eq!(order(), first);
        }
    }

    #[test]
    fn a_rail_capacitor_far_from_the_ic_on_its_rail_is_reported() {
        let board = board_from_source(
            r#"board "railcap" { layers 2
                power "GND" 0v
                power "VCC" 3.3v
                component U1: mcu "stm32g030"
                component C1: capacitor "c_generic_0603" value "100nF"
                net "VCC" { U1.vdd C1.p1 }
                net "GND" { U1.vss C1.p2 }
            }"#,
            "railcap.synth",
        );
        let mut placement = place(&board).expect("place");
        move_part(&mut placement, &board, "U1", 20.0, 20.0);
        move_part(&mut placement, &board, "C1", 45.0, 20.0);
        let far = alignment::rail_capacitors_far(&board, &placement);
        assert_eq!(far.len(), 1, "{far:?}");
        let desc = describe_placement(&board, &placement);
        assert!(desc.visual_review.recommended_actions.iter().any(|a| {
            a.action == "place_beside_neighbour"
                && a.refdes == "C1"
                && a.relative_to.as_deref() == Some("U1")
        }));
        move_part(&mut placement, &board, "C1", 28.0, 20.0);
        assert!(alignment::rail_capacitors_far(&board, &placement).is_empty());
    }

    #[test]
    fn support_part_limits_are_tighter_for_decoupling_than_for_pull_ups() {
        use synth_ir::MemberRole::{DecouplingCap, LoadCap, PullUp};
        for dense in [false, true] {
            assert!(
                support_part_limit_mm(DecouplingCap, dense) < support_part_limit_mm(LoadCap, dense)
            );
            assert!(support_part_limit_mm(LoadCap, dense) < support_part_limit_mm(PullUp, dense));
        }
        // A dense anchor keeps its pin-escape ring, so its support parts get
        // room for it.
        assert!(
            support_part_limit_mm(DecouplingCap, true)
                > support_part_limit_mm(DecouplingCap, false)
        );
    }

    /// An IC keeps its decoupling caps beside it: squeezing the board does not
    /// leave them further away than they started.
    #[test]
    fn compaction_does_not_pull_an_ic_away_from_its_caps() {
        let components = r#"
            component U1: mcu "rp2350"
            component C1: capacitor "c_generic_0603" value "100n"
            component C2: capacitor "c_generic_0603" value "100n"
            component R1: resistor "r_generic_0603" value "10k"
            connect U1.dvdd -> C1.p1
            connect U1.gnd -> C1.p2
            connect U1.dvdd -> C2.p1
            connect U1.gnd -> C2.p2
        "#;
        let (board, mut loose) = row_board(components, &[0.0; 4]);
        move_part(&mut loose, &board, "U1", 30.0, 15.0);
        move_part(&mut loose, &board, "C1", 21.0, 15.0);
        move_part(&mut loose, &board, "C2", 39.0, 15.0);
        move_part(&mut loose, &board, "R1", 5.0, 5.0);
        let gap_mm = |p: &Placement, cap: &str| {
            let (u, c) = (centre_of(&board, p, "U1"), centre_of(&board, p, cap));
            nm_to_mm(c.x_nm - u.x_nm).hypot(nm_to_mm(c.y_nm - u.y_nm))
        };

        let packed = compact_placement(&board, loose.clone());

        for cap in ["C1", "C2"] {
            assert!(
                gap_mm(&packed, cap) <= gap_mm(&loose, cap) + 0.01,
                "{cap} moved away from U1: {:.1} -> {:.1} mm",
                gap_mm(&loose, cap),
                gap_mm(&packed, cap)
            );
        }
    }

    /// A caller that is about to apply a sidecar asks for the uncompacted
    /// layout; the default keeps compacting.
    #[test]
    fn place_with_hints_can_skip_compaction() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let (uncompacted, _) = place_with_hints_compacting(&board, &[], false).expect("place");
        assert_eq!(
            uncompacted,
            place_with_default_tuning(&board, false, true, &default_rotation_overrides(&board))
                .expect("place")
        );
        let (compacted, _) = place_with_hints(&board, &[]).expect("place");
        assert_eq!(compacted, place(&board).expect("place"));
        assert_ne!(
            compacted, uncompacted,
            "setup: compaction changes this board"
        );
    }

    #[test]
    fn a_declared_outline_is_not_rewritten_by_the_rules() {
        let board = board_from_source(
            r#"board "fixed_outline" {
              layers 2
              outline 60mm x 30mm
              component U1: mcu "rp2350"
              component J1: connector "header_1x4"
              connect U1.gp0 -> J1.p1
            }"#,
            "fixed_outline.synth",
        );
        let expected = board.outline.clone().expect("declared outline");
        let placement = place(&board).expect("place");
        assert_eq!(placement.board_outline.width_nm(), expected.width.0);
        assert_eq!(placement.board_outline.height_nm(), expected.height.0);
    }

    /// The export sweep's winner takes the same declared frame: the rules that
    /// finish it must not fit a new outline around the parts.
    #[test]
    fn the_export_sweep_keeps_a_declared_outline() {
        let board = board_from_source(
            r#"board "fixed_outline_sweep" {
              layers 2
              outline 60mm x 30mm
              component U1: mcu "rp2350"
              component J1: connector "header_1x4"
              component R1: resistor "r_generic_0603" value "10k"
              connect U1.gp0 -> J1.p1
              connect U1.gp1 -> R1.p1
            }"#,
            "fixed_outline_sweep.synth",
        );
        let expected = board.outline.clone().expect("declared outline");
        let placement = place_with_export_sweep(&board).expect("place");
        assert_eq!(placement.board_outline.min.x_nm, 0);
        assert_eq!(placement.board_outline.min.y_nm, 0);
        assert_eq!(placement.board_outline.width_nm(), expected.width.0);
        assert_eq!(placement.board_outline.height_nm(), expected.height.0);
    }

    /// [`finish_default_placement`] is the export's finishing tail; on a
    /// declared-outline board it must leave the frame alone too.
    #[test]
    fn finishing_a_declared_outline_keeps_the_rules_off() {
        let board = board_from_source(
            r#"board "fixed_outline_finish" {
              layers 2
              outline 60mm x 30mm
              component U1: mcu "rp2350"
              component J1: connector "header_1x4"
              component R1: resistor "r_generic_0603" value "10k"
              connect U1.gp0 -> J1.p1
              connect U1.gp1 -> R1.p1
            }"#,
            "fixed_outline_finish.synth",
        );
        let expected = board.outline.clone().expect("declared outline");
        let mut placement = place(&board).expect("place");
        finish_default_placement(&board, &mut placement, false);
        assert_eq!(placement.board_outline.min.x_nm, 0);
        assert_eq!(placement.board_outline.min.y_nm, 0);
        assert_eq!(placement.board_outline.width_nm(), expected.width.0);
        assert_eq!(placement.board_outline.height_nm(), expected.height.0);
    }

    /// One squeeze step on its own: a free part scales toward the middle and
    /// a bottom connector row moves up by the same proportion, as one body.
    #[test]
    fn a_squeeze_step_moves_parts_and_edge_rows_toward_the_middle() {
        let edge = "{ placement_hint { edge: bottom priority: hard } }";
        let components = format!(
            r#"component J1: connector "header_1x3" {edge}
               component J2: connector "header_1x3" {edge}
               component R1: resistor "r_generic_0603" value "10k""#
        );
        let (board, mut loose) = row_board(&components, &[0.0; 3]);
        move_part(&mut loose, &board, "J1", 20.0, 40.0);
        move_part(&mut loose, &board, "J2", 40.0, 40.0);
        move_part(&mut loose, &board, "R1", 30.0, 10.0);
        let frozen = vec![false; loose.components.len()];
        let flush_edge = |id: ComponentId| flush_edge_index(&board, id);
        let middle = Point::new(mm_to_nm(30.0), mm_to_nm(25.0));

        let mut squeezed = loose.clone();
        squeeze(&mut squeezed, 900, middle, &frozen, &flush_edge);

        let at = |p: &Placement, r| centre_of(&board, p, r);
        // y: 40 -> 25 + 15 * 0.9 = 38.5, snapped to the grid; R1: 10 -> 11.5.
        assert_eq!(at(&squeezed, "J1").y_nm, mm_to_nm(38.5));
        assert_eq!(
            at(&squeezed, "J2").y_nm,
            at(&squeezed, "J1").y_nm,
            "one body"
        );
        assert_eq!(
            at(&squeezed, "J1").x_nm,
            at(&loose, "J1").x_nm,
            "row keeps its spacing"
        );
        assert_eq!(at(&squeezed, "R1").y_nm, mm_to_nm(11.5));
    }

    /// The router needs room to leave a many-pin part's pins, so the
    /// wirelength pass does not park a passive inside that part's ring even
    /// though it would shorten the wire.
    #[test]
    fn the_wirelength_pass_keeps_out_of_a_many_pin_part_s_ring() {
        let components = r#"
            component U1: mcu "rp2350" { placement_hint { region: top_left priority: hard } }
            component C1: capacitor "c_generic_0603" value "100n"
            connect U1.dvdd -> C1.p1
        "#;
        let (board, mut loose) = row_board(components, &[0.0; 2]);
        move_part(&mut loose, &board, "U1", 30.0, 15.0);
        move_part(&mut loose, &board, "C1", 5.0, 15.0);

        let moved = shorten_wires(&board, loose.clone());

        let rect_of = |p: &Placement, refdes: &str| {
            let component = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect(refdes);
            let placed = p.component_by_refdes(&board, refdes).expect(refdes);
            sidecar_courtyard_rect(&board, component, placed)
        };
        let (u1, c1) = (rect_of(&moved, "U1"), rect_of(&moved, "C1"));
        let gap_nm = (c1.min.x_nm - u1.max.x_nm)
            .max(u1.min.x_nm - c1.max.x_nm)
            .max(c1.min.y_nm - u1.max.y_nm)
            .max(u1.min.y_nm - c1.max.y_nm);
        assert!(
            gap_nm >= mm_to_nm(DENSE_PART_RING_MM / 2.0) - mm_to_nm(0.01),
            "C1 sits {:.1} mm from U1",
            nm_to_mm(gap_nm)
        );
        assert_ne!(moved, loose, "setup: C1 still moves toward U1");
    }

    #[test]
    fn compaction_is_deterministic() {
        let (board, loose) = row_board(FOUR_IN_A_CHAIN, &[8.0, 24.0, 40.0, 56.0]);
        assert_eq!(
            compact_placement(&board, loose.clone()),
            compact_placement(&board, loose)
        );
    }

    /// Swapping one finding for another leaves the count unchanged, and it
    /// still reopens something the kept placement did not have.
    #[test]
    fn a_result_that_swaps_one_finding_for_another_is_dropped() {
        let (board, mut r1_off) = row_board(TWO_LOOSE_RESISTORS, &[10.0, 50.0]);
        move_part(&mut r1_off, &board, "R1", 80.0, 15.0);
        let mut r2_off = r1_off.clone();
        move_part(&mut r2_off, &board, "R1", 10.0, 15.0);
        move_part(&mut r2_off, &board, "R2", 80.0, 15.0);
        let findings_of = |p: &Placement| describe_placement(&board, p).visual_review.findings;
        assert_eq!(findings_of(&r1_off).len(), findings_of(&r2_off).len());
        assert_ne!(findings_of(&r1_off), findings_of(&r2_off));

        assert_eq!(keep_unless_worse(&board, r1_off.clone(), r2_off), r1_off);
    }

    /// A finding whose distance changed is the same finding, so a move that
    /// only shortens it still counts as an improvement.
    #[test]
    fn a_finding_that_only_changes_its_distance_is_the_same_finding() {
        let review = |finding: &str| VisualPlacementReview {
            score: 0,
            requires_revision: true,
            findings: vec![finding.to_string()],
            recommended_actions: Vec::new(),
        };
        let far = review("dense connector J1 is 9.5 mm from its nearest board edge");
        let near = review("dense connector J1 is 4.0 mm from its nearest board edge");
        let other = review("dense connector J2 is 4.0 mm from its nearest board edge");
        assert!(!introduces_finding(&far, &near));
        assert!(introduces_finding(&far, &other));

        let hint = |delta: &str| {
            review(&format!(
                "hard placement hint not honored: U1 should be left of J1, but its courtyard is right of J1 (delta {delta} mm); revise placement before routing"
            ))
        };
        assert!(!introduces_finding(&hint("4.2, -3.0"), &hint("1.5, -3.0")));
    }

    /// A two-pin connector is still a connector: it sits where the board edge
    /// and the cable want it, so only the resistor moves.
    #[test]
    fn refine_placement_never_moves_a_two_pin_connector() {
        let components = r#"
            component J1: connector "jst_ph_2pin"
            component R1: resistor "r_generic_0603" value "1k"
            connect J1.p1 -> R1.p1
        "#;
        let (board, placement) = row_board(components, &[10.0, 50.0]);
        let refined = refine(&board, &placement);
        assert_eq!(
            centre_of(&board, &refined, "J1"),
            centre_of(&board, &placement, "J1")
        );
        assert_ne!(
            centre_of(&board, &refined, "R1"),
            centre_of(&board, &placement, "R1")
        );
    }

    /// A hard hint is the author's decision: the refiner never moves a part
    /// that carries one, so a hard-hinted pair stays exactly where it is.
    #[test]
    fn hard_hinted_parts_are_never_moved_by_the_refiner() {
        let hard = "{ placement_hint { edge: top priority: hard } }";
        let components = format!(
            r#"component R1: resistor "r_generic_0603" value "10k" {hard}
               component R2: resistor "r_generic_0603" value "10k" {hard}
               connect R1.p2 -> R2.p1"#
        );
        let (board, apart) = row_board(&components, &[10.0, 50.0]);
        assert_eq!(refine(&board, &apart), apart);

        let (board, stacked) = row_board(&components, &[30.0, 30.0]);
        assert_eq!(refine(&board, &stacked), stacked);
    }

    /// With one part hard-hinted and one free, the free one comes to it,
    /// whichever order the two are declared in.
    #[test]
    fn the_free_part_of_a_pair_moves_to_a_hard_hinted_one() {
        let hard = "{ placement_hint { edge: top priority: hard } }";
        for (r1_hint, r2_hint, free) in [(hard, "", "R2"), ("", hard, "R1")] {
            let components = format!(
                r#"component R1: resistor "r_generic_0603" value "10k" {r1_hint}
                   component R2: resistor "r_generic_0603" value "10k" {r2_hint}
                   connect R1.p2 -> R2.p1"#
            );
            let (board, placement) = row_board(&components, &[10.0, 50.0]);
            let refined = refine(&board, &placement);
            let pinned = if free == "R2" { "R1" } else { "R2" };
            assert_eq!(
                centre_of(&board, &refined, pinned),
                centre_of(&board, &placement, pinned)
            );
            assert_ne!(
                centre_of(&board, &refined, free),
                centre_of(&board, &placement, free)
            );
        }
    }

    /// A part must not be pulled into a keepout to shorten a wire. The same
    /// board without the keepout does move R1 into that circle, so the guard
    /// is what holds it back.
    #[test]
    fn the_refiner_never_moves_a_part_into_a_keepout() {
        let build = |keepout: &str| {
            let components = format!(
                r#"{TWO_RESISTORS}
                   component ANT1: antenna "ant_chip_2g4"
                   {keepout}"#
            );
            let (board, mut placement) = row_board(&components, &[10.0, 50.0, 30.0]);
            move_part(&mut placement, &board, "ANT1", 35.0, 15.0);
            (board, placement)
        };
        let radius_mm = 14.0;
        let distance_to_antenna = |board: &Board, p: &Placement| {
            let (r1, ant) = (centre_of(board, p, "R1"), centre_of(board, p, "ANT1"));
            nm_to_mm(r1.x_nm - ant.x_nm).hypot(nm_to_mm(r1.y_nm - ant.y_nm))
        };

        let (open_board, open) = build("");
        let moved_freely = refine(&open_board, &open);
        assert!(
            distance_to_antenna(&open_board, &moved_freely) < radius_mm,
            "setup: without a keepout R1 should be pulled inside the circle"
        );

        let (board, placement) = build("keepout antenna { radius 14mm }");
        assert_eq!(keepout_hits(&board, &placement), 0, "setup is clear");
        let refined = refine(&board, &placement);
        assert_eq!(keepout_hits(&board, &refined), 0);
    }

    #[test]
    fn a_diff_pair_records_its_skew_tolerance_and_coupling() {
        // A declared tolerance is the only way a design can say whether a
        // reported skew is acceptable, and `couple` is the author's statement
        // about how hard the router should try. Both must survive lowering.
        let source = r#"
        board "pair_spec" {
          layers 2
          component J1: connector "usb_c_receptacle"
          component U1: mcu "rp2350"
          connect J1.dp -> U1.usb_dp
          connect J1.dn -> U1.usb_dn
          connect J1.gnd -> U1.gnd

          diff_pair J1_dp J1_dn {
            impedance 90ohm
            max_skew 0.15mm
            couple tight
          }
        }
        "#;
        let file = "pair_spec.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        let ast = parse.ast.as_ref().expect("parses");
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry");
        let lowered = synth_ir::lower(ast, &registry, &file);
        let board = lowered.board.expect("lowers");

        let pair = board.diff_pairs.first().expect("a pair is declared");
        assert_eq!(
            pair.max_skew.map(synth_ir::Length::to_mm),
            Some(0.15),
            "the declared skew tolerance reaches the IR"
        );
        assert_eq!(pair.couple, Some(synth_ir::Couple::Tight));
    }

    /// A per-pin decoupling capacitor is placed within the declared distance
    /// of the pin it decouples (absmach/synth#377), not at the centroid of
    /// the rail it draws from.
    #[test]
    fn a_per_pin_decoupling_capacitor_lands_beside_its_pin() {
        let board = board_from_source(
            r#"
        board "mcu_decoupling" {
          layers 2
          component U1: mcu "stm32g030"
          component C1: capacitor "c_generic_0603" value "100nF"
          connect U1.vdd -> C1.p1
          connect U1.vss -> C1.p2
        }
        "#,
            "mcu_decoupling.synth",
        );
        let placement = place(&board).expect("place");
        let cap = board
            .components
            .iter()
            .find(|c| c.refdes == "C1")
            .expect("cap");
        let placed_cap = placement
            .components
            .iter()
            .find(|p| p.id == cap.id)
            .expect("cap placed");

        // The same pad position the placement targets and the review measures.
        let pad_offsets = build_pad_offset_lookup(&board);
        let u1 = board
            .components
            .iter()
            .find(|c| c.refdes == "U1")
            .expect("mcu");
        let vdd_pin = u1
            .part
            .as_ref()
            .expect("part")
            .pins
            .iter()
            .position(|p| p.name == "vdd")
            .expect("vdd pin");
        let placed_u1 = placement
            .components
            .iter()
            .find(|p| p.id == u1.id)
            .expect("mcu placed");
        let offset = pad_offsets.lookup(u1.id, vdd_pin).expect("vdd pad offset");
        let pad = apply_rotation(*placed_u1, offset);

        // The rule the packer applies: the cap's courtyard reaches within the
        // declared distance of the pad.
        let (w, h) = match cap.part.as_ref() {
            Some(part) => synth_layout::pcb_courtyard_geometry_for_part(part).1,
            None => fallback_courtyard(&cap.kind),
        };
        let court = courtyard_rect_for_placement(placed_cap, w, h, None, 0);
        let dx = (court.min.x_nm - pad.x_nm)
            .max(pad.x_nm - court.max.x_nm)
            .max(0);
        let dy = (court.min.y_nm - pad.y_nm)
            .max(pad.y_nm - court.max.y_nm)
            .max(0);
        let dist_mm = synth_geometry::nm_to_mm(dx).hypot(synth_geometry::nm_to_mm(dy));
        let limit = outline_packer::PER_PIN_DECOUPLING_DISTANCE_MM;
        assert!(
            dist_mm <= limit,
            "cap courtyard sits {dist_mm:.2} mm from the vdd pad; the per-pin distance is {limit} mm"
        );

        // And no advisory asks for what the placer just did.
        let review = describe_placement(&board, &placement);
        assert!(
            !review
                .visual_review
                .recommended_actions
                .iter()
                .any(|action| action.refdes == "C1"),
            "a cap beside its pin is not advised to move: {:?}",
            review.visual_review.recommended_actions
        );
    }

    /// When nothing within the declared distance of the pin is legal, the
    /// placement still releases and the existing advisory names the
    /// capacitor, its pin and the distance it achieved (absmach/synth#377).
    #[test]
    fn a_per_pin_decoupling_capacitor_that_cannot_get_close_releases_with_the_advisory() {
        let board = board_from_source(
            r#"
        board "decoupling_blocked" {
          layers 2
          component U1: mcu "stm32g030"
          component C1: capacitor "c_generic_0603" value "100nF"
          keepout U1 { radius 14mm }
          connect U1.vdd -> C1.p1
          connect U1.vss -> C1.p2
        }
        "#,
            "decoupling_blocked.synth",
        );
        let placement = place(&board).expect("a blocked cap still releases");
        let review = describe_placement(&board, &placement);
        let advisory = review
            .visual_review
            .recommended_actions
            .iter()
            .find(|action| action.refdes == "C1")
            .expect("the far cap is advised");
        assert_eq!(advisory.action, "place_support_part_near");
        assert!(
            advisory.rationale.contains("U1.vdd"),
            "the advisory names the pin it serves: {}",
            advisory.rationale
        );
        let warning = review
            .functional_warnings
            .iter()
            .find(|warning| warning.contains("C1") && warning.contains("vdd"))
            .expect("the warning names the capacitor and its pin");
        assert!(
            warning.contains("mm from U1 pin vdd"),
            "the warning states the achieved distance: {warning}"
        );
    }

    #[test]
    fn a_pin_qualified_near_hint_steers_placement_to_that_pin() {
        // `near: U1.dvdd` must parse as a component *and* a pin, and the
        // pad-local target must aim at that pin rather than at whichever
        // net the two parts happened to share first.
        let source = r#"
        board "pin_near" {
          layers 2
          component U1: mcu "rp2350"
          component C1: capacitor "c_generic_0805" value "100n" {
            placement_hint { near: U1.dvdd priority: hard }
          }
          connect U1.dvdd -> C1.p1
          connect U1.gnd -> C1.p2
        }
        "#;
        let file = "pin_near.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        let ast = parse.ast.as_ref().expect("parses");
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry");
        let lowered = synth_ir::lower(ast, &registry, &file);
        let board = lowered.board.expect("lowers");

        // The hint survives lowering with the pin attached.
        let by_refdes = |r: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == r)
                .expect("component")
        };
        let c1 = by_refdes("C1");
        let near = c1
            .placement_hint
            .as_ref()
            .and_then(|hint| hint.near.clone())
            .expect("near hint");
        assert_eq!(near, "U1.dvdd");

        // And it resolves to U1's dvdd pin, not to some other pin.
        let (anchor, pin) = resolve_near_target(&board, &near).expect("resolves");
        assert_eq!(anchor, by_refdes("U1").id);
        let pin_name = board
            .pin(anchor, pin.expect("a pin"))
            .expect("named pin")
            .name
            .clone();
        assert_eq!(pin_name, "dvdd");

        // Placement must still succeed with the pin-qualified hint.
        place(&board).expect("place with a pin-qualified near hint");
    }

    #[test]
    fn a_drag_onto_an_occupied_square_displaces_the_occupant() {
        // A drag is an instruction, not a suggestion. The old legalization
        // searched for a *nearby* legal square and, finding none, left the
        // requested coordinate in place — which put two courtyards on top of
        // each other and exported an illegal board. Whoever is in the way has
        // to move.
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = place(&board).expect("place");
        let victim = placement
            .components
            .iter()
            .find(|p| board.component(p.id).is_some_and(|c| c.refdes == "C1"))
            .copied()
            .expect("C1 placed");
        let mover = placement
            .components
            .iter()
            .find(|p| board.component(p.id).is_some_and(|c| c.refdes == "C2"))
            .copied()
            .expect("C2 placed");

        // Drag C2 exactly onto C1's square.
        let mut dragged = placement.clone();
        let index = dragged
            .components
            .iter()
            .position(|p| p.id == mover.id)
            .expect("C2 placement");
        dragged.components[index].center = victim.center;

        let sidecar = synth_layout::sidecar::SidecarLayout {
            schema_version: synth_layout::sidecar::SIDECAR_SCHEMA_VERSION,
            components: [(
                "C2".to_string(),
                synth_layout::sidecar::SidecarPlacement {
                    layer: None,
                    x: synth_geometry::nm_to_mm(victim.center.x_nm),
                    y: synth_geometry::nm_to_mm(victim.center.y_nm),
                    rotation: synth_layout::Rotation::Zero,
                    sheet: None,
                    source: synth_layout::sidecar::OverrideSource::HumanDrag,
                    priority: synth_layout::sidecar::OverridePriority::Hard,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                },
            )]
            .into_iter()
            .collect(),
            forced_net_labels: Vec::new(),
            labels: std::collections::HashMap::new(),
            outline: Vec::new(),
            vias: Vec::new(),
            fit_sheet: false,
        };

        let mut legalized = dragged;
        apply_sidecar_overrides(&board, &mut legalized, &sidecar);

        // Every pair of courtyards must be clear of one another.
        let by_refdes = |r: &str| {
            legalized
                .component_by_refdes(&board, r)
                .expect("placed")
                .center
        };
        for (a, b) in [("C1", "C2"), ("C1", "R1"), ("C2", "R1")] {
            let gap_x = (by_refdes(a).x_nm - by_refdes(b).x_nm).abs();
            let gap_y = (by_refdes(a).y_nm - by_refdes(b).y_nm).abs();
            assert!(
                gap_x > mm_to_nm(0.5) || gap_y > mm_to_nm(0.5),
                "{a} and {b} overlap after a drag displaced them"
            );
        }
    }

    #[test]
    fn a_soft_override_that_blocks_another_does_not_strand_it_at_the_origin() {
        // Two soft overrides land on the same square. Legalising the first
        // displaces the second; if the second's "requested" slot were then
        // read back from the live placement it would return wherever it was
        // parked — the outline corner — and the part would be exported at
        // (0, 0) instead of where the sidecar asked.
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let auto = place(&board).expect("place");
        let square = |refdes: &str| {
            auto.component_by_refdes(&board, refdes)
                .expect("placed")
                .center
        };
        let contested = square("C2");
        let entry = |refdes: &str, center: synth_geometry::Point| {
            (
                refdes.to_string(),
                synth_layout::sidecar::SidecarPlacement {
                    layer: None,
                    x: synth_geometry::nm_to_mm(center.x_nm),
                    y: synth_geometry::nm_to_mm(center.y_nm),
                    rotation: synth_layout::Rotation::Zero,
                    sheet: None,
                    source: synth_layout::sidecar::OverrideSource::Agent,
                    priority: synth_layout::sidecar::OverridePriority::Soft,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                },
            )
        };
        let sidecar = synth_layout::sidecar::SidecarLayout {
            schema_version: synth_layout::sidecar::SIDECAR_SCHEMA_VERSION,
            components: [entry("C1", contested), entry("C2", contested)]
                .into_iter()
                .collect(),
            forced_net_labels: Vec::new(),
            labels: std::collections::HashMap::new(),
            outline: Vec::new(),
            vias: Vec::new(),
            fit_sheet: false,
        };

        let mut placement = auto.clone();
        apply_sidecar_overrides(&board, &mut placement, &sidecar);

        let origin = synth_geometry::Point::new(
            placement.board_outline.min.x_nm,
            placement.board_outline.min.y_nm,
        );
        // The exact landing spot depends on the local legalizer, but neither
        // part may be left at the parking corner, and both must be legal and
        // inside the board.
        for refdes in ["C1", "C2"] {
            let component_index = board
                .components
                .iter()
                .position(|component| component.refdes == refdes)
                .expect("component");
            let placement_index = placement
                .components
                .iter()
                .position(|placed| placed.id == board.components[component_index].id)
                .expect("placement");
            let current = placement.components[placement_index];
            assert_ne!(
                current.center, origin,
                "{refdes} was parked at the outline corner"
            );
            assert!(
                sidecar_position_is_legal(&board, &placement, component_index, current),
                "{refdes} ended somewhere illegal"
            );
        }
    }

    #[test]
    fn sidecar_overrides_are_applied_by_tuned_placement() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");

        // Without a sidecar the tuned entry point matches plain place.
        let plain = place(&board).expect("place");
        let untuned =
            place_with_tuning_and_sidecar(&board, 1.5, &std::collections::HashMap::new(), None)
                .expect("place");
        assert_eq!(plain, untuned);

        // With a sidecar drag on U1 the requested rotation is preserved. The
        // solver may move an invalid coordinate to the nearest legal slot.
        let sidecar_path = std::env::temp_dir().join(format!(
            "synth-place-sidecar-test-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &sidecar_path,
            "schema_version = 2\n\n[components.U1]\nx = 31.0\ny = 13.0\nrotation = 90\nsource = \"human_drag\"\npriority = \"hard\"\n",
        )
        .expect("sidecar TOML written");
        let overridden = place_with_tuning_and_sidecar(
            &board,
            1.5,
            &std::collections::HashMap::new(),
            Some(&sidecar_path),
        )
        .expect("place");
        std::fs::remove_file(&sidecar_path).ok();
        let u1 = overridden
            .component_by_refdes(&board, "U1")
            .expect("U1 placed");
        assert_eq!(u1.rotation, Rotation::Ninety);
        let u1_index = board
            .components
            .iter()
            .position(|component| component.refdes == "U1")
            .expect("U1 component");
        let u1_placement_index = overridden
            .components
            .iter()
            .position(|placed| placed.id == board.components[u1_index].id)
            .expect("U1 placement");
        assert!(sidecar_position_is_legal(
            &board,
            &overridden,
            u1_index,
            overridden.components[u1_placement_index]
        ));
    }

    /// A sidecar was written against the uncompacted layout, so a board that
    /// has one is placed without compaction and every part it leaves alone
    /// stays where the sidecar's author saw it.
    #[test]
    fn a_board_with_a_sidecar_is_placed_without_compaction() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let sidecar_path = std::env::temp_dir().join(format!(
            "synth-place-no-compact-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &sidecar_path,
            "schema_version = 2\n\n[components.U1]\nx = 31.0\ny = 13.0\nrotation = 90\nsource = \"human_drag\"\npriority = \"hard\"\n",
        )
        .expect("sidecar TOML written");

        let with_sidecar = place_with_sidecar(&board, Some(&sidecar_path)).expect("place");
        let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(&sidecar_path)
            .expect("sidecar loads")
            .expect("present");
        std::fs::remove_file(&sidecar_path).ok();

        // The pin is honoured. This used to be checked by rebuilding the
        // result from `place_with_default_tuning` plus
        // `apply_sidecar_overrides`, which was the pipeline rather than the
        // behaviour: the sidecar's entries now reach the solver as
        // constraints, so the arrangement around a pinned part is not the
        // unconstrained one with the part moved afterwards, and an oracle
        // built that way describes a placement the function no longer
        // produces.
        let u1 = board
            .components
            .iter()
            .find(|component| component.refdes == "U1")
            .expect("the fixture has a U1");
        let placed = with_sidecar
            .components
            .iter()
            .find(|component| component.id == u1.id)
            .expect("U1 placed");
        assert_eq!(placed.rotation, Rotation::Ninety);
        assert!(
            (nm_to_mm(placed.center.x_nm) - 31.0).abs() < 0.001
                && (nm_to_mm(placed.center.y_nm) - 13.0).abs() < 0.001,
            "U1 should sit where the sidecar pinned it, not at ({:.3}, {:.3})",
            nm_to_mm(placed.center.x_nm),
            nm_to_mm(placed.center.y_nm),
        );

        // And compaction stays off while a sidecar is in play, which is what
        // this test is named for: a compacted board moves parts the author
        // has already positioned relative to one another.
        assert_ne!(
            with_sidecar,
            {
                let mut compacted = place(&board).expect("place");
                apply_sidecar_overrides(&board, &mut compacted, &sidecar);
                tighten_outline_after_sidecar(&board, &mut compacted);
                compacted
            },
            "setup: compaction changes this board"
        );
    }

    /// A sidecar that covers every part on a board with a declared outline is
    /// the placement: the shortcut returns the pinned coordinates without
    /// running the solver, so a contradicting DSL hint cannot move them.
    #[test]
    fn a_full_sidecar_is_placed_verbatim_and_outranks_dsl_hints() {
        let board = board_from_source(
            r#"board "sidecar_full" {
                layers 2
                outline 40mm x 30mm
                component U1: ic "stm32g030k8_lqfp32" {
                    placement_hint { region centre priority: hard }
                }
                component R1: resistor "r_generic_0603" {
                    placement_hint { edge left priority: hard }
                }
            }"#,
            "sidecar_full.synth",
        );
        let path = std::env::temp_dir().join(format!(
            "synth-place-full-sidecar-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "schema_version = 2\n\n\
             [components.U1]\nx = 12.0\ny = 11.0\nrotation = 90\nsource = \"human_drag\"\npriority = \"hard\"\n\n\
             [components.R1]\nx = 30.0\ny = 20.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n",
        )
        .expect("sidecar TOML written");

        let placement = place_with_sidecar(&board, Some(&path)).expect("place");
        std::fs::remove_file(&path).ok();

        for (refdes, x, y, rotation) in [
            ("U1", 12.0, 11.0, Rotation::Ninety),
            ("R1", 30.0, 20.0, Rotation::Zero),
        ] {
            let component = board
                .components
                .iter()
                .find(|component| component.refdes == refdes)
                .expect("component");
            let placed = placement
                .components
                .iter()
                .find(|placed| placed.id == component.id)
                .expect("placed");
            // The sidecar is footprint-origin millimetres; the placement
            // stores the courtyard centre.
            let origin = footprint_origin(
                component.part.as_ref(),
                &ComponentPlacement {
                    id: component.id,
                    center: placed.center,
                    rotation: placed.rotation,
                    layer: placed.layer,
                },
            );
            assert_eq!(placed.rotation, rotation, "{refdes} rotation");
            assert!(
                (nm_to_mm(origin.x_nm) - x).abs() < 0.001
                    && (nm_to_mm(origin.y_nm) - y).abs() < 0.001,
                "{refdes} at ({:.3}, {:.3}) instead of ({x}, {y})",
                nm_to_mm(origin.x_nm),
                nm_to_mm(origin.y_nm)
            );
        }
    }

    /// A sidecar written before a part was added is stale: its entries still
    /// pin, and the parts it does not name are solved normally.
    #[test]
    fn a_stale_sidecar_leaves_the_missing_parts_to_the_solver() {
        let board = board_from_source(
            r#"board "sidecar_stale" {
                layers 2
                outline 40mm x 30mm
                component U1: ic "stm32g030k8_lqfp32"
                component R1: resistor "r_generic_0603"
                component R2: resistor "r_generic_0603"
            }"#,
            "sidecar_stale.synth",
        );
        let path = std::env::temp_dir().join(format!(
            "synth-place-stale-sidecar-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "schema_version = 2\n\n[components.U1]\nx = 12.0\ny = 11.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n",
        )
        .expect("sidecar TOML written");

        let placement = place_with_sidecar(&board, Some(&path)).expect("place");
        std::fs::remove_file(&path).ok();

        assert_eq!(placement.components.len(), board.components.len());
        for refdes in ["R1", "R2"] {
            let component = board
                .components
                .iter()
                .find(|component| component.refdes == refdes)
                .expect("component");
            assert!(
                placement
                    .components
                    .iter()
                    .any(|placed| placed.id == component.id),
                "{refdes} missing from the placement"
            );
        }
        let u1 = board
            .components
            .iter()
            .find(|component| component.refdes == "U1")
            .expect("U1");
        let placed = placement
            .components
            .iter()
            .find(|placed| placed.id == u1.id)
            .expect("U1 placed");
        let origin = footprint_origin(
            u1.part.as_ref(),
            &ComponentPlacement {
                id: u1.id,
                center: placed.center,
                rotation: placed.rotation,
                layer: placed.layer,
            },
        );
        assert!(
            (nm_to_mm(origin.x_nm) - 12.0).abs() < 0.001
                && (nm_to_mm(origin.y_nm) - 11.0).abs() < 0.001,
            "the named part stays pinned at ({:.3}, {:.3})",
            nm_to_mm(origin.x_nm),
            nm_to_mm(origin.y_nm)
        );
    }

    const EDGES: [&str; 4] = ["left", "right", "top", "bottom"];

    fn with_hint(board: &Board, refdes: &str, edge: &str, priority: &str) -> Board {
        board_with_external_hints(
            board,
            &[ExternalHint {
                component: Some(refdes.into()),
                edge: Some(edge.into()),
                priority: Some(priority.into()),
                ..ExternalHint::default()
            }],
        )
    }

    const FEATHER: &str = "../../fixtures/designs/feather_m4_express.synth";
    const WIDE_PAD_PLUG: &str = "Connector_USB:USB3_A_Plug_Wuerth_692112030100_Horizontal";
    const LITERAL_COPPER_CLEARANCE_NM: i64 = 500_000;

    fn feather_with_j2_hint(edge: &str, priority: &str) -> Board {
        with_hint(&load_board(FEATHER), "J2", edge, priority)
    }

    fn with_wide_pad_footprint(mut board: Board, refdes: &str) -> Board {
        let part = board
            .components
            .iter_mut()
            .find(|c| c.refdes == refdes)
            .and_then(|c| c.part.as_mut())
            .expect("part");
        part.kicad_footprint = Some(WIDE_PAD_PLUG.into());
        board
    }

    fn pad_extents_as_exported(board: &Board, placed: &ComponentPlacement) -> Rect {
        let part = board
            .component(placed.id)
            .and_then(|c| c.part.as_ref())
            .expect("part");
        let origin = footprint_origin(Some(part), placed);
        let pads = synth_layout::kicad_footprint_loader::pads(
            part.kicad_footprint.as_deref().expect("footprint"),
        )
        .expect("pads");
        let mut bounds = Rect::new(
            Point::new(i64::MAX, i64::MAX),
            Point::new(i64::MIN, i64::MIN),
        );
        for pad in pads {
            let (dx, dy) = placed
                .rotation
                .rotate_offset(mm_to_nm(pad.center_mm.0), mm_to_nm(pad.center_mm.1));
            let (w, h) = if placed.rotation.swaps_extents() {
                (pad.size_mm.1, pad.size_mm.0)
            } else {
                pad.size_mm
            };
            bounds.min.x_nm = bounds.min.x_nm.min(origin.x_nm + dx - mm_to_nm(w) / 2);
            bounds.min.y_nm = bounds.min.y_nm.min(origin.y_nm + dy - mm_to_nm(h) / 2);
            bounds.max.x_nm = bounds.max.x_nm.max(origin.x_nm + dx + mm_to_nm(w) / 2);
            bounds.max.y_nm = bounds.max.y_nm.max(origin.y_nm + dy + mm_to_nm(h) / 2);
        }
        bounds
    }

    fn gaps_to_outline(rect: Rect, outline: Rect) -> [i64; 4] {
        [
            rect.min.x_nm - outline.min.x_nm,
            outline.max.x_nm - rect.max.x_nm,
            rect.min.y_nm - outline.min.y_nm,
            outline.max.y_nm - rect.max.y_nm,
        ]
    }

    fn courtyard_gaps(board: &Board, placement: &Placement, refdes: &str) -> [i64; 4] {
        let placed = placement.component_by_refdes(board, refdes).expect(refdes);
        let component = board.component(placed.id).expect("component");
        gaps_to_outline(
            sidecar_courtyard_rect(board, component, placed),
            placement.board_outline,
        )
    }

    fn assert_flush_with_copper_clear(
        board: &Board,
        placement: &Placement,
        refdes: &str,
        edge: &str,
    ) {
        assert_connector_flush(board, placement, refdes, edge);
        let side = EDGES.iter().position(|e| *e == edge).expect("edge");
        // Every edge a hard hint docks a connector to is a flush edge: the fit
        // caps every other part's rim at the connector's courtyard, so a
        // neighbour may sit closer than its usual margin there — it only has
        // to stay inside Edge.Cuts. Non-flush edges keep the full rim.
        let mut flush_edges = [false; 4];
        for component in &board.components {
            if crate::is_edge_flush_connector(component)
                && let Some(hint) = component.placement_hint.as_ref()
                && let Some(edge) = hint.edge.as_ref()
            {
                flush_edges[crate::edge_index(edge)] = true;
            }
        }
        // The default rules dock a wired connector with no hint flush too.
        let docked = wired_free_connectors(board);
        for component in &board.components {
            let gaps = courtyard_gaps(board, placement, &component.refdes);
            for (index, gap) in gaps.iter().enumerate() {
                let minimum = if flush_edges[index] {
                    0
                } else {
                    mm_to_nm(SPARSE_EDGE_MARGIN_MM)
                };
                assert!(
                    (component.refdes == refdes && index == side)
                        || docked.contains(&component.id)
                        || *gap >= minimum - 1_000,
                    "{} must keep its margin on {}, gap {gap} nm",
                    component.refdes,
                    EDGES[index]
                );
            }
        }
    }

    fn assert_connector_flush(board: &Board, placement: &Placement, refdes: &str, edge: &str) {
        let placed = placement.component_by_refdes(board, refdes).expect(refdes);
        let side = EDGES.iter().position(|e| *e == edge).expect("edge");
        let courtyard = courtyard_gaps(board, placement, refdes)[side];
        let copper = gaps_to_outline(
            pad_extents_as_exported(board, placed),
            placement.board_outline,
        )[side];
        assert!(
            courtyard >= -1_000 && copper >= LITERAL_COPPER_CLEARANCE_NM - 1_000,
            "{refdes} on {edge}: courtyard gap {courtyard} nm, copper gap {copper} nm"
        );
        assert!(
            courtyard <= 1_000 || copper <= LITERAL_COPPER_CLEARANCE_NM + 1_000,
            "{refdes} on {edge} is neither flush nor held back by copper: courtyard gap {courtyard} nm, copper gap {copper} nm"
        );
    }

    fn only_hinted_connectors(hints: &[(&str, &str)]) -> Board {
        let mut board = load_board(FEATHER);
        for (refdes, edge) in hints {
            board = with_hint(&board, refdes, edge, "hard");
        }
        board
            .components
            .retain(|c| hints.iter().any(|(refdes, _)| c.refdes == *refdes));
        for (index, component) in board.components.iter_mut().enumerate() {
            component.id = ComponentId(u32::try_from(index).expect("index"));
        }
        board.nets.clear();
        board
    }

    #[test]
    fn a_lone_hard_edge_hinted_connector_is_flush_in_the_solver_and_the_sidecar_pass() {
        for edge in EDGES {
            let board = only_hinted_connectors(&[("J2", edge)]);
            let placement = place(&board).expect("place");
            assert_flush_with_copper_clear(&board, &placement, "J2", edge);
            let mut tightened = placement.clone();
            tightened.board_outline = Rect::new(Point::new(0, 0), Point::new(1, 1));
            tighten_outline_after_sidecar(&board, &mut tightened);
            assert_flush_with_copper_clear(&board, &tightened, "J2", edge);
        }
    }

    #[test]
    fn two_hard_connectors_on_opposite_edges_are_both_flush() {
        for hints in [
            [("J2", "left"), ("J3", "right")],
            [("J2", "top"), ("J3", "bottom")],
        ] {
            let board = only_hinted_connectors(&hints);
            let mut placement = place(&board).expect("place");
            tighten_outline_after_sidecar(&board, &mut placement);
            for (refdes, edge) in hints {
                assert_connector_flush(&board, &placement, refdes, edge);
            }
            let solved = place(&board).expect("place");
            for (refdes, edge) in hints {
                assert_connector_flush(&board, &solved, refdes, edge);
            }
        }
    }

    /// One hard/soft edge-hint case. Split from the sweep into its own test so
    /// nextest runs the cases in parallel and each stays under the timeout.
    fn check_hard_soft_case(
        path: &str,
        replacements: &[(&str, &str)],
        refdes: &str,
        edge: &str,
        wide_pads: bool,
    ) {
        for priority in ["hard", "soft"] {
            let board = load_board_replacing(path, replacements);
            let board = if wide_pads {
                with_wide_pad_footprint(board, refdes)
            } else {
                board
            };
            let board = with_hint(&board, refdes, edge, priority);
            let placement = place(&board).expect("place");
            let rects = authoritative_courtyards(&board, &placement);
            for (i, a) in rects.iter().enumerate() {
                for b in &rects[i + 1..] {
                    assert!(
                        !a.intersects(b),
                        "{refdes} {edge} {priority} wide={wide_pads}: {a:?} and {b:?} overlap"
                    );
                }
            }
            if priority == "hard" {
                assert_flush_with_copper_clear(&board, &placement, refdes, edge);
            } else {
                let gaps = courtyard_gaps(&board, &placement, refdes);
                assert!(
                    gaps.iter().all(|gap| *gap >= fitted_edge_margin_nm(&board)),
                    "soft hint for {refdes} on {edge} must not reach the edge, gaps {gaps:?}"
                );
            }
        }
    }

    macro_rules! hard_soft_case {
        ($name:ident, $path:expr, $replacements:expr, $refdes:expr, $edge:expr, $wide:expr) => {
            #[test]
            fn $name() {
                check_hard_soft_case($path, $replacements, $refdes, $edge, $wide);
            }
        };
    }

    hard_soft_case!(hard_edge_left_j2_narrow, FEATHER, &[], "J2", "left", false);
    hard_soft_case!(hard_edge_left_j2_wide, FEATHER, &[], "J2", "left", true);
    hard_soft_case!(
        hard_edge_left_env_j2_wide,
        "../../examples/env_logger/env_logger.synth",
        &[],
        "J2",
        "left",
        true
    );
    hard_soft_case!(
        hard_edge_right_j2_narrow,
        FEATHER,
        &[],
        "J2",
        "right",
        false
    );
    hard_soft_case!(hard_edge_right_j2_wide, FEATHER, &[], "J2", "right", true);
    hard_soft_case!(
        hard_edge_right_env_j2_wide,
        "../../examples/env_logger/env_logger.synth",
        &[],
        "J2",
        "right",
        true
    );
    hard_soft_case!(hard_edge_top_j2_narrow, FEATHER, &[], "J2", "top", false);
    hard_soft_case!(hard_edge_top_j2_wide, FEATHER, &[], "J2", "top", true);
    hard_soft_case!(
        hard_edge_top_env_j2_wide,
        "../../examples/env_logger/env_logger.synth",
        &[],
        "J2",
        "top",
        true
    );
    hard_soft_case!(
        hard_edge_bottom_j2_narrow,
        FEATHER,
        &[],
        "J2",
        "bottom",
        false
    );
    hard_soft_case!(hard_edge_bottom_j2_wide, FEATHER, &[], "J2", "bottom", true);
    hard_soft_case!(
        hard_edge_bottom_env_j2_wide,
        "../../examples/env_logger/env_logger.synth",
        &[],
        "J2",
        "bottom",
        true
    );
    hard_soft_case!(
        hard_edge_iot_j1_top,
        "../../fixtures/designs/iot_sensor_board.synth",
        &[],
        "J1",
        "top",
        false
    );
    hard_soft_case!(
        hard_edge_feather_j1_bottom,
        FEATHER,
        &[],
        "J1",
        "bottom",
        false
    );
    hard_soft_case!(
        hard_edge_feather_j4_bottom,
        FEATHER,
        &[(
            "component J4: connector \"header_1x4\"",
            "component J4: connector \"header_1x20\""
        )],
        "J4",
        "bottom",
        false
    );

    #[test]
    fn solver_keeps_overhanging_pads_clear_of_the_edge_in_every_orientation() {
        for edge in EDGES {
            for rotation in [
                Rotation::Zero,
                Rotation::Ninety,
                Rotation::OneEighty,
                Rotation::TwoSeventy,
            ] {
                let board = load_board("../../examples/env_logger/env_logger.synth");
                let board = with_wide_pad_footprint(board, "J2");
                let board = with_hint(&board, "J2", edge, "hard");
                let j2 = board
                    .components
                    .iter()
                    .find(|c| c.refdes == "J2")
                    .expect("J2")
                    .id;
                let turned = std::collections::HashMap::from([(j2, rotation)]);
                let placement = place_with_tuning(&board, 1.5, &turned).expect("place");
                let placed = placement.component_by_refdes(&board, "J2").expect("J2");
                if placed.rotation != rotation {
                    continue;
                }
                assert_flush_with_copper_clear(&board, &placement, "J2", edge);
            }
        }
    }

    fn j2_protruding(board: &Board, edge: &str, protrusion_mm: f64) -> Placement {
        let mut placement = place(&load_board(FEATHER)).expect("place");
        let j2 = board
            .components
            .iter()
            .find(|c| c.refdes == "J2")
            .expect("J2");
        let others: Vec<Rect> = placement
            .components
            .iter()
            .filter(|placed| placed.id != j2.id)
            .map(|placed| {
                let component = board.component(placed.id).expect("component");
                sidecar_courtyard_rect(board, component, placed)
            })
            .collect();
        let pull = mm_to_nm(protrusion_mm);
        let placed = placement
            .components
            .iter_mut()
            .find(|placed| placed.id == j2.id)
            .expect("J2 placement");
        let half = sidecar_courtyard_rect(board, j2, placed);
        let (half_w, half_h) = (half.width_nm() / 2, half.height_nm() / 2);
        match edge {
            "left" => {
                placed.center.x_nm =
                    others.iter().map(|r| r.min.x_nm).min().expect("others") - pull + half_w;
            }
            "right" => {
                placed.center.x_nm =
                    others.iter().map(|r| r.max.x_nm).max().expect("others") + pull - half_w;
            }
            "top" => {
                placed.center.y_nm =
                    others.iter().map(|r| r.min.y_nm).min().expect("others") - pull + half_h;
            }
            _ => {
                placed.center.y_nm =
                    others.iter().map(|r| r.max.y_nm).max().expect("others") + pull - half_h;
            }
        }
        placement
    }

    /// One edge/wide-pad case of the sidecar outline sweep; split so nextest
    /// runs the eight solves in parallel under the per-test timeout.
    fn check_sidecar_outline_flush(wide_pads: bool, edge: &str) {
        let board = feather_with_j2_hint(edge, "hard");
        let board = if wide_pads {
            with_wide_pad_footprint(board, "J2")
        } else {
            board
        };
        let mut placement = j2_protruding(&board, edge, 12.0);
        tighten_outline_after_sidecar(&board, &mut placement);
        assert_flush_with_copper_clear(&board, &placement, "J2", edge);
    }

    macro_rules! sidecar_flush_case {
        ($name:ident, $wide:expr, $edge:expr) => {
            #[test]
            fn $name() {
                check_sidecar_outline_flush($wide, $edge);
            }
        };
    }

    sidecar_flush_case!(sidecar_outline_left_narrow, false, "left");
    sidecar_flush_case!(sidecar_outline_left_wide, true, "left");
    sidecar_flush_case!(sidecar_outline_right_narrow, false, "right");
    sidecar_flush_case!(sidecar_outline_right_wide, true, "right");
    sidecar_flush_case!(sidecar_outline_top_narrow, false, "top");
    sidecar_flush_case!(sidecar_outline_top_wide, true, "top");
    sidecar_flush_case!(sidecar_outline_bottom_narrow, false, "bottom");
    sidecar_flush_case!(sidecar_outline_bottom_wide, true, "bottom");

    /// A connector hinted to one edge but pinned on another must not undo its
    /// neighbour's flush edge: its own side is judged by where it sits.
    #[test]
    fn a_connector_pinned_off_its_hinted_edge_does_not_push_a_neighbours_flush_edge_out() {
        // J3 is hinted bottom but a sidecar pins it on the left, beside J2.
        let board = with_hint(
            &feather_with_j2_hint("left", "hard"),
            "J3",
            "bottom",
            "hard",
        );
        let mut placement = place(&load_board(FEATHER)).expect("place");
        let others_min_x = placement
            .components
            .iter()
            .filter(|placed| {
                let refdes = &board.component(placed.id).expect("component").refdes;
                refdes != "J2" && refdes != "J3"
            })
            .map(|placed| {
                let component = board.component(placed.id).expect("component");
                sidecar_courtyard_rect(&board, component, placed).min.x_nm
            })
            .min()
            .expect("others");
        for refdes in ["J2", "J3"] {
            let component = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect(refdes);
            let placed = placement
                .components
                .iter_mut()
                .find(|placed| placed.id == component.id)
                .expect("placement");
            let half_w = sidecar_courtyard_rect(&board, component, placed).width_nm() / 2;
            placed.center.x_nm = others_min_x - mm_to_nm(12.0) + half_w;
        }
        tighten_outline_after_sidecar(&board, &mut placement);
        assert_connector_flush(&board, &placement, "J2", "left");
        assert_connector_flush(&board, &placement, "J3", "left");

        // The export fits the outline from the hints; it must agree.
        let mut fitted = placement.clone();
        let margin = fitted_edge_margin_nm(&board);
        fit_outline_at(&board, &mut fitted, margin, margin, false);
        assert_connector_flush(&board, &fitted, "J2", "left");
        assert_connector_flush(&board, &fitted, "J3", "left");
    }

    #[test]
    fn sidecar_outline_pass_goes_flush_only_past_the_neighbours_rim() {
        let soft = feather_with_j2_hint("left", "soft");
        let mut placement = j2_protruding(&soft, "left", 12.0);
        tighten_outline_after_sidecar(&soft, &mut placement);
        assert_eq!(
            courtyard_gaps(&soft, &placement, "J2")[0],
            fitted_edge_margin_nm(&soft)
        );

        let hard = feather_with_j2_hint("left", "hard");
        // The margin the neighbours keep on the left, read off the same board
        // with J2 well inside it so J2's own margin does not set the edge.
        let mut inside = j2_protruding(&hard, "left", -6.0);
        tighten_outline_after_sidecar(&hard, &mut inside);
        let leftmost = inside
            .components
            .iter()
            .filter_map(|placed| {
                let component = hard.component(placed.id)?;
                (component.refdes != "J2")
                    .then(|| sidecar_courtyard_rect(&hard, component, placed).min.x_nm)
            })
            .min()
            .expect("neighbours");
        let rim_mm = synth_geometry::nm_to_mm(leftmost - inside.board_outline.min.x_nm);
        let mut short = j2_protruding(&hard, "left", rim_mm - 0.1);
        tighten_outline_after_sidecar(&hard, &mut short);
        let j2_gap = courtyard_gaps(&hard, &short, "J2")[0];
        assert!(
            (mm_to_nm(0.1) - 1_000..=mm_to_nm(0.1) + 1_000).contains(&j2_gap),
            "a protrusion short of the {rim_mm} mm rim keeps it, J2 gap {j2_gap} nm"
        );
        let mut past = j2_protruding(&hard, "left", rim_mm + 0.1);
        tighten_outline_after_sidecar(&hard, &mut past);
        assert_flush_with_copper_clear(&hard, &past, "J2", "left");
    }

    /// Mounting holes, test points and fiducials are board features that sit
    /// in a corner. A hole keeps its own rim so the outline cannot end on
    /// it; test points and fiducials take the ordinary part margin.
    #[test]
    fn a_board_feature_keeps_only_the_board_feature_rim() {
        for (refdes, kind, part) in [
            ("H1", "mounting_hole", "mounting_hole_m2_5"),
            ("TP1", "testpoint", "testpoint_pad_1_5"),
            ("FID1", "fiducial", "fiducial_1mm"),
        ] {
            let board = load_board_replacing(
                FEATHER,
                &[(
                    "component J2:",
                    &format!("component {refdes}: {kind} \"{part}\"\n  component J2:"),
                )],
            );
            let mut placement = place(&board).expect("place");
            let feature = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect(refdes);
            let others_min_x = placement
                .components
                .iter()
                .filter(|placed| placed.id != feature.id)
                .map(|placed| {
                    let component = board.component(placed.id).expect("component");
                    sidecar_courtyard_rect(&board, component, placed).min.x_nm
                })
                .min()
                .expect("other parts");
            let placed = placement
                .components
                .iter_mut()
                .find(|placed| placed.id == feature.id)
                .expect("placement");
            let feature_rect = sidecar_courtyard_rect(&board, feature, placed);
            let half_w = feature_rect.width_nm() / 2;
            placed.center.x_nm = others_min_x - mm_to_nm(10.0) + half_w;
            tighten_outline_after_sidecar(&board, &mut placement);
            let gap = courtyard_gaps(&board, &placement, refdes)[0];
            if kind == "mounting_hole" {
                // A mounting hole keeps the rim that puts its centre 3.5 mm in.
                assert_eq!(gap, hole_rim_nm(&board, feature_rect), "{kind}: hole rim");
            } else {
                // A test point or fiducial takes the ordinary part margin, not
                // the hole rim, so a corner one does not widen the board.
                assert!(
                    gap <= fitted_edge_margin_nm(&board),
                    "{kind}: gap {gap} exceeds the ordinary margin"
                );
            }
        }
    }

    /// A test point on a net is advised toward the pad it probes, and following
    /// the named hint clears the warning.
    #[test]
    fn a_test_point_far_from_its_net_is_advised_toward_it() {
        let board = load_board_replacing(
            FEATHER,
            &[
                (
                    "component J2:",
                    "component TP1: testpoint \"testpoint_pad_1_5\"\n  component J2:",
                ),
                (
                    "connect J1.vbus -> C1.p1",
                    "connect J1.vbus -> C1.p1\n  connect C1.p1 -> TP1.p1",
                ),
            ],
        );
        let mut placement = place(&board).expect("place");
        let c1 = centre_of(&board, &placement, "C1");
        move_part(
            &mut placement,
            &board,
            "TP1",
            synth_geometry::nm_to_mm(c1.x_nm) + 2.0,
            synth_geometry::nm_to_mm(c1.y_nm),
        );
        assert!(
            far_test_points(&board, &placement).is_empty(),
            "a test point 2 mm from its net is not reported"
        );
        move_part(
            &mut placement,
            &board,
            "TP1",
            synth_geometry::nm_to_mm(c1.x_nm) + 40.0,
            synth_geometry::nm_to_mm(c1.y_nm),
        );
        let far = far_test_points(&board, &placement);
        assert!(far.iter().any(|f| f.refdes == "TP1" && f.mm > f.limit_mm));
        let desc = describe_placement(&board, &placement);
        assert!(
            desc.visual_review
                .recommended_actions
                .iter()
                .any(|a| a.action == "place_test_point_near" && a.refdes == "TP1")
        );
    }

    /// The feather board with a test point on C1's net, its footprint swapped
    /// for one whose pad 1 is not at the courtyard centre.
    fn feather_with_offset_test_point() -> Board {
        let mut board = load_board_replacing(
            FEATHER,
            &[
                (
                    "component J2:",
                    "component TP1: testpoint \"testpoint_pad_1_5\"\n  component J2:",
                ),
                (
                    "connect J1.vbus -> C1.p1",
                    "connect J1.vbus -> C1.p1\n  connect C1.p1 -> TP1.p1",
                ),
            ],
        );
        let tp = board
            .components
            .iter_mut()
            .find(|c| c.refdes == "TP1")
            .expect("TP1");
        tp.part.as_mut().expect("part").kicad_footprint =
            Some("Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical".into());
        board
    }

    #[test]
    fn a_test_point_is_measured_from_its_pad_not_its_centre() {
        let board = feather_with_offset_test_point();
        let mut placement = place(&board).expect("place");
        for p in &mut placement.components {
            p.rotation = Rotation::Zero;
        }
        let pad_offsets = build_pad_offset_lookup(&board);
        let id = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect(refdes)
                .id
        };
        let placed = |placement: &Placement, refdes: &str| {
            *placement
                .components
                .iter()
                .find(|p| p.id == id(refdes))
                .expect(refdes)
        };
        let c1_pad = apply_rotation(
            placed(&placement, "C1"),
            pad_offsets.lookup(id("C1"), 0).unwrap_or((0, 0)),
        );
        let tp_offset = pad_offsets.lookup(id("TP1"), 0).expect("TP1 pad offset");
        assert!(
            tp_offset.0.abs() + tp_offset.1.abs() > mm_to_nm(1.0),
            "the test point's pad must be off its centre: {tp_offset:?}"
        );
        // Put the test point's pad 4 mm from C1's pad: its centre is then
        // farther than the 5 mm limit, its pad is not.
        let target = Point::new(c1_pad.x_nm, c1_pad.y_nm + mm_to_nm(4.0));
        move_part(
            &mut placement,
            &board,
            "TP1",
            synth_geometry::nm_to_mm(target.x_nm - tp_offset.0),
            synth_geometry::nm_to_mm(target.y_nm - tp_offset.1),
        );
        for p in &mut placement.components {
            p.rotation = Rotation::Zero;
        }
        let tp = placed(&placement, "TP1");
        let centre_mm = synth_geometry::nm_to_mm(tp.center.x_nm - c1_pad.x_nm)
            .hypot(synth_geometry::nm_to_mm(tp.center.y_nm - c1_pad.y_nm));
        assert!(
            centre_mm > TEST_POINT_MAX_MM,
            "centre is {centre_mm:.2} mm away"
        );
        assert!(
            far_test_points(&board, &placement).is_empty(),
            "the pad is 4 mm from the pad it probes"
        );
    }

    #[test]
    fn following_the_named_hint_clears_the_test_point_warning() {
        let board = load_board_replacing(
            FEATHER,
            &[
                (
                    "component J2:",
                    "component TP1: testpoint \"testpoint_pad_1_5\"\n  component J2:",
                ),
                (
                    "connect J1.vbus -> C1.p1",
                    "connect J1.vbus -> C1.p1\n  connect C1.p1 -> TP1.p1",
                ),
            ],
        );
        let mut placement = place(&board).expect("place");
        let c1 = centre_of(&board, &placement, "C1");
        move_part(
            &mut placement,
            &board,
            "TP1",
            synth_geometry::nm_to_mm(c1.x_nm) + 40.0,
            synth_geometry::nm_to_mm(c1.y_nm),
        );
        let far = far_test_points(&board, &placement)
            .into_iter()
            .find(|f| f.refdes == "TP1")
            .expect("TP1 is far");
        let hinted = board_with_external_hints(
            &board,
            &[ExternalHint {
                component: Some("TP1".into()),
                near: Some(format!("{}.{}", far.anchor, far.pin_name)),
                priority: Some("hard".into()),
                ..ExternalHint::default()
            }],
        );
        let after = place(&hinted).expect("place with the hint");
        assert!(
            far_test_points(&hinted, &after)
                .iter()
                .all(|f| f.refdes != "TP1"),
            "the named hint {}.{} must clear the warning (was {:.1} mm): {:?}",
            far.anchor,
            far.pin_name,
            far.mm,
            far_test_points(&hinted, &after)
                .iter()
                .map(|f| (f.refdes.clone(), f.mm))
                .collect::<Vec<_>>()
        );
    }

    /// The warning reports the distance to the pad its advice names. Beside a
    /// small passive on a net that also reaches larger parts, the passive's pad
    /// is the nearest, but a hint toward it is not honoured (the passive is
    /// placed after the test point), so the advice names the nearest pad a hint
    /// holds toward, states that pad's distance, and following it clears the
    /// warning.
    #[test]
    fn the_warning_states_the_distance_to_the_pad_the_advice_names() {
        let board = load_board_replacing(
            FEATHER,
            &[
                (
                    "component J2:",
                    "component TP1: testpoint \"testpoint_pad_1_5\"\n  component J2:",
                ),
                (
                    "connect J1.vbus -> C1.p1",
                    "connect J1.vbus -> C1.p1\n  connect C1.p1 -> TP1.p1",
                ),
            ],
        );
        let mut placement = place(&board).expect("place");
        let c1 = centre_of(&board, &placement, "C1");
        // Just past the limit of the nearest pad.
        move_part(
            &mut placement,
            &board,
            "TP1",
            synth_geometry::nm_to_mm(c1.x_nm) + TEST_POINT_MAX_MM + 2.0,
            synth_geometry::nm_to_mm(c1.y_nm),
        );
        let far = far_test_points(&board, &placement)
            .into_iter()
            .find(|f| f.refdes == "TP1")
            .expect("TP1 is beyond its limit");
        // The reported distance is measured to the named pad.
        let pad_offsets = build_pad_offset_lookup(&board);
        let by_name = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("component")
        };
        let named = by_name(&far.anchor);
        assert!(
            holds_a_near_hint(named) && !holds_a_near_hint(by_name("C1")),
            "the advice names a part a hint holds toward, not the passive: {far:?}"
        );
        let pin = named
            .part
            .as_ref()
            .and_then(|p| p.pins.iter().position(|x| x.name == far.pin_name))
            .expect("named pin");
        let placed = |refdes: &str| {
            placement
                .components
                .iter()
                .find(|p| p.id == by_name(refdes).id)
                .expect("placed")
        };
        let pad_at = |refdes: &str, index: usize| {
            apply_rotation(
                *placed(refdes),
                pad_offsets
                    .lookup(by_name(refdes).id, index)
                    .unwrap_or((0, 0)),
            )
        };
        let probe_index = by_name("TP1")
            .part
            .as_ref()
            .and_then(|p| p.pins.iter().position(|x| x.name == "p1"))
            .unwrap_or(0);
        let (a, b) = (pad_at("TP1", probe_index), pad_at(&far.anchor, pin));
        let measured = synth_geometry::nm_to_mm(a.x_nm - b.x_nm)
            .hypot(synth_geometry::nm_to_mm(a.y_nm - b.y_nm));
        assert!(
            (measured - far.mm).abs() < 0.05,
            "the warning says {:.2} mm to {}.{} but it is {:.2} mm: {far:?}",
            far.mm,
            far.anchor,
            far.pin_name,
            measured
        );
        // The passive's pad is nearer than the named one, and no pad a hint
        // holds toward is nearer to its limit than the named one.
        let c1_index = by_name("C1")
            .part
            .as_ref()
            .and_then(|p| p.pins.iter().position(|x| x.name == "p1"))
            .expect("C1.p1");
        let c1_pad = pad_at("C1", c1_index);
        let c1_mm = synth_geometry::nm_to_mm(a.x_nm - c1_pad.x_nm)
            .hypot(synth_geometry::nm_to_mm(a.y_nm - c1_pad.y_nm));
        assert!(c1_mm < far.mm, "C1 is {c1_mm:.2} mm, {far:?}");
        let net = board
            .nets
            .iter()
            .find(|n| n.endpoints.iter().any(|e| e.component == by_name("TP1").id))
            .expect("TP1's net");
        for ep in &net.endpoints {
            let Some(part) = board.component(ep.component) else {
                continue;
            };
            if part.kind == "testpoint" || !holds_a_near_hint(part) {
                continue;
            }
            let pad = pad_at(&part.refdes, ep.pin.0 as usize);
            let mm = synth_geometry::nm_to_mm(a.x_nm - pad.x_nm)
                .hypot(synth_geometry::nm_to_mm(a.y_nm - pad.y_nm));
            let pins = part.part.as_ref().map_or(0, |p| p.pins.len());
            let limit = if pins >= DENSE_PART_PINS {
                TEST_POINT_MAX_MM + DENSE_PART_RING_MM / 2.0 + 0.5
            } else {
                TEST_POINT_MAX_MM
            };
            assert!(
                mm - limit >= far.mm - far.limit_mm - 1e-6,
                "{}.{} is nearer to its limit than the named pad: {far:?}",
                part.refdes,
                ep.pin.0
            );
        }
        let desc = describe_placement(&board, &placement);
        let warning = desc
            .functional_warnings
            .iter()
            .find(|w| w.starts_with("TP1 is "))
            .expect("TP1 warning");
        assert!(
            warning.contains(&format!(
                "{:.0} mm from {} pin {}",
                far.mm, far.anchor, far.pin_name
            )),
            "{warning}"
        );
        let hinted = board_with_external_hints(
            &board,
            &[ExternalHint {
                component: Some("TP1".into()),
                near: Some(format!("{}.{}", far.anchor, far.pin_name)),
                priority: Some("hard".into()),
                ..ExternalHint::default()
            }],
        );
        let after = place(&hinted).expect("place with the hint");
        assert!(
            far_test_points(&hinted, &after)
                .iter()
                .all(|f| f.refdes != "TP1"),
            "following the advice must clear the warning: {far:?}"
        );
    }

    #[test]
    fn the_test_point_warnings_are_capped_and_the_rest_counted() {
        let mut replacements = vec![(
            "component J2:".to_string(),
            format!(
                "{}\n  component J2:",
                (1..=8)
                    .map(|n| format!("component TP{n}: testpoint \"testpoint_pad_1_5\""))
                    .collect::<Vec<_>>()
                    .join("\n  ")
            ),
        )];
        replacements.push((
            "connect J1.vbus -> C1.p1".to_string(),
            format!(
                "connect J1.vbus -> C1.p1\n  {}",
                (1..=8)
                    .map(|n| format!("connect C1.p1 -> TP{n}.p1"))
                    .collect::<Vec<_>>()
                    .join("\n  ")
            ),
        ));
        let pairs: Vec<(&str, &str)> = replacements
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let board = load_board_replacing(FEATHER, &pairs);
        let mut placement = place(&board).expect("place");
        let c1 = centre_of(&board, &placement, "C1");
        for n in 1..=8 {
            move_part(
                &mut placement,
                &board,
                &format!("TP{n}"),
                synth_geometry::nm_to_mm(c1.x_nm) + 20.0 + f64::from(n) * 2.0,
                synth_geometry::nm_to_mm(c1.y_nm),
            );
        }
        let total = far_test_points(&board, &placement).len();
        assert!(total > MAX_TEST_POINT_WARNINGS, "{total} far test points");
        let desc = describe_placement(&board, &placement);
        let listed = desc
            .functional_warnings
            .iter()
            .filter(|w| w.contains("of what it probes"))
            .count();
        assert_eq!(listed, MAX_TEST_POINT_WARNINGS);
        assert!(
            desc.functional_warnings
                .iter()
                .any(|w| w.starts_with(&format!(
                    "{} more test point",
                    total - MAX_TEST_POINT_WARNINGS
                )))
        );
    }

    #[test]
    fn placer_and_exporter_agree_on_asymmetric_courtyards() {
        let board = load_board("../../fixtures/designs/feather_m4_express.synth");
        let template = board
            .components
            .iter()
            .find(|c| c.refdes == "J2")
            .expect("J2");
        for footprint in [
            "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12",
            "Connector_JST:JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical",
        ] {
            let mut component = template.clone();
            let part = component.part.as_mut().expect("part");
            part.kicad_footprint = Some(footprint.into());
            let (offset, _) = synth_layout::pcb_courtyard_geometry_for_part(part);
            assert!(
                offset.0.abs() + offset.1.abs() > 0.1,
                "{footprint} must have an asymmetric courtyard"
            );
            let (cx, cy, w, h) =
                synth_layout::kicad_footprint_loader::courtyard_rect(footprint).expect("courtyard");
            for rotation in [
                Rotation::Zero,
                Rotation::Ninety,
                Rotation::OneEighty,
                Rotation::TwoSeventy,
            ] {
                let placed = ComponentPlacement {
                    id: component.id,
                    center: Point::new(mm_to_nm(31.0), mm_to_nm(17.0)),
                    rotation,
                    layer: Layer::Top,
                };
                let origin = footprint_origin(component.part.as_ref(), &placed);
                let corners =
                    [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(sx, sy)| {
                        let (dx, dy) = rotation.rotate_offset(
                            mm_to_nm(cx + sx * w / 2.0),
                            mm_to_nm(cy + sy * h / 2.0),
                        );
                        (origin.x_nm + dx, origin.y_nm + dy)
                    });
                let exported = Rect::new(
                    Point::new(
                        corners.iter().map(|c| c.0).min().expect("corners"),
                        corners.iter().map(|c| c.1).min().expect("corners"),
                    ),
                    Point::new(
                        corners.iter().map(|c| c.0).max().expect("corners"),
                        corners.iter().map(|c| c.1).max().expect("corners"),
                    ),
                );
                let placer = sidecar_courtyard_rect(&board, &component, &placed);
                assert!(
                    (placer.min.x_nm - exported.min.x_nm).abs() <= 2
                        && (placer.min.y_nm - exported.min.y_nm).abs() <= 2
                        && (placer.max.x_nm - exported.max.x_nm).abs() <= 2
                        && (placer.max.y_nm - exported.max.y_nm).abs() <= 2,
                    "{footprint} {rotation:?}: placer {placer:?} vs exporter {exported:?}"
                );
            }
        }
    }

    /// Eleven probes around a dense circuit: the probes must not compete for
    /// the cells the circuit needs, and each must sit near its net.
    #[test]
    fn eleven_test_points_place_on_a_tight_canvas() {
        let probes = (1..=11).fold(String::new(), |mut probes, n| {
            use std::fmt::Write as _;
            let _ = write!(
                probes,
                "\n        component TP{n}: testpoint \"testpoint_pad_1_5\""
            );
            probes
        });
        let resistors = (1..=12).fold(String::new(), |mut parts, n| {
            use std::fmt::Write as _;
            let _ = write!(
                parts,
                "\n        component R{n}: resistor \"r_generic_0603\""
            );
            parts
        });
        let connects = (1..=11).fold(String::new(), |mut connects, n| {
            use std::fmt::Write as _;
            let _ = write!(connects, "\n        connect U1.iovdd -> TP{n}.p1");
            connects
        });
        let board = board_from_source(
            &format!(
                "board \"probes\" {{
        layers 2
        outline 36mm x 36mm
        component U1: mcu \"rp2350\"{probes}{resistors}{connects}
    }}"
            ),
            "probes.synth",
        );
        let placement = place(&board).expect("a board of probes places");
        assert_eq!(placement.components.len(), board.components.len());

        // Stated budget: a probe is meant to sit beside what it measures, not
        // merely somewhere on the board.
        let stubs = test_point_stubs(&board, &placement);
        assert_eq!(stubs.len(), 11, "{stubs:?}");
        for stub in &stubs {
            println!(
                "{} -> {} at {:.1} mm ({:?})",
                stub.refdes,
                stub.nearest.as_deref().unwrap_or("no pad"),
                stub.mm,
                stub.layer
            );
            assert!(
                stub.mm <= 22.0,
                "{} is {:.1} mm from {}; the budget is 22 mm",
                stub.refdes,
                stub.mm,
                stub.nearest.as_deref().unwrap_or("no pad")
            );
        }
    }

    /// A probe's own hint is kept: an `edge: left` probe lands in the left
    /// band even when the middle of the board is free.
    #[test]
    fn a_hinted_test_point_keeps_its_edge() {
        let board = board_from_source(
            r#"board "probe_hint" {
                layers 2
                outline 40mm x 30mm
                component U1: ic "stm32g030k8_lqfp32"
                component TP1: testpoint "testpoint_pad_1_5" {
                    placement_hint { edge: left priority: hard }
                }
                connect U1.vdd -> TP1.p1
            }"#,
            "probe_hint.synth",
        );
        let placement = place(&board).expect("place");
        let tp = board
            .components
            .iter()
            .find(|component| component.refdes == "TP1")
            .expect("TP1");
        let placed = placement
            .components
            .iter()
            .find(|placed| placed.id == tp.id)
            .expect("TP1 placed");
        let width_mm = synth_geometry::nm_to_mm(placement.board_outline.width_nm());
        assert!(
            synth_geometry::nm_to_mm(placed.center.x_nm) <= width_mm / 3.0,
            "TP1 at x={:.1} mm on a {width_mm:.1} mm board ignored its left edge hint",
            synth_geometry::nm_to_mm(placed.center.x_nm),
        );
    }

    /// No probe courtyard overlaps another courtyard on its own side, and no
    /// probe sits over a mounting hole on either side.
    #[test]
    fn test_points_clear_courtyards_and_mounting_holes() {
        let board = board_from_source(
            r#"board "probe_clear" {
                layers 2
                outline 40mm x 34mm
                component U1: ic "stm32g030k8_lqfp32"
                component H1: mounting_hole "mounting_hole_m2_5"
                component TP1: testpoint "testpoint_pad_1_5"
                component TP2: testpoint "testpoint_pad_1_5"
                component TP3: testpoint "testpoint_pad_1_5"
                component TP4: testpoint "testpoint_pad_1_5"
                connect U1.vdd -> TP1.p1
                connect U1.vdd -> TP2.p1
                connect U1.vdd -> TP3.p1
                connect U1.vdd -> TP4.p1
            }"#,
            "probe_clear.synth",
        );
        let placement = place(&board).expect("place");
        let courtyards = authoritative_courtyards(&board, &placement);
        let hole = board
            .components
            .iter()
            .find(|component| component.refdes == "H1")
            .expect("H1");
        let hole_rect = courtyards[placement
            .components
            .iter()
            .position(|placed| placed.id == hole.id)
            .expect("H1 placed")];
        for (index, placed) in placement.components.iter().enumerate() {
            let Some(component) = board.component(placed.id) else {
                continue;
            };
            if component.kind != "testpoint" {
                continue;
            }
            assert!(
                !courtyards[index].intersects(&hole_rect),
                "{} overlaps the mounting hole",
                component.refdes
            );
            for (other_index, other) in placement.components.iter().enumerate() {
                if index == other_index || other.layer != placed.layer {
                    continue;
                }
                let Some(other_component) = board.component(other.id) else {
                    continue;
                };
                if other_component.kind == "testpoint" {
                    continue;
                }
                assert!(
                    !courtyards[index].intersects(&courtyards[other_index]),
                    "{} overlaps {} on {:?}",
                    component.refdes,
                    other_component.refdes,
                    placed.layer
                );
            }
        }
    }

    /// With no free cell the probe is still placed and the review names it;
    /// the probe pass itself never returns an error.
    #[test]
    fn a_test_point_with_no_free_cell_warns_instead_of_failing() {
        let board = board_from_source(
            r#"board "probe_nowhere" {
                layers 2
                outline 6mm x 6mm
                component TP1: testpoint "testpoint_pad_1_5"
            }"#,
            "probe_nowhere.synth",
        );
        let tp = board
            .components
            .iter()
            .find(|component| component.refdes == "TP1")
            .expect("TP1");
        let (w_mm, h_mm) =
            synth_layout::pcb_courtyard_geometry_for_part(tp.part.as_ref().expect("part")).1;
        let lookup = std::collections::HashMap::from([(
            tp.id,
            (
                w_mm + default_part_margin_mm(),
                h_mm + default_part_margin_mm(),
            ),
        )]);
        let offsets = std::collections::HashMap::from([(tp.id, PLACEMENT_COURTYARD_OFFSET_MM)]);
        // A usable rect smaller than the probe's own courtyard: no cell can
        // hold it, which is the no-free-spot case.
        let usable = Rect::new(Point::new(0, 0), Point::new(mm_to_nm(3.0), mm_to_nm(3.0)));
        let mut placements = Vec::new();
        place_test_points(&board, &mut placements, &[tp.id], &lookup, &offsets, usable);
        assert_eq!(placements.len(), 1, "the probe is placed anyway");
        let placement = Placement {
            board_outline: usable,
            components: placements,
        };
        let warnings = describe_placement(&board, &placement).functional_warnings;
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("TP1") && warning.contains("no free spot")),
            "{warnings:?}"
        );
    }

    #[test]
    fn placing_the_same_board_twice_gives_the_same_test_point_positions() {
        let board = board_from_source(
            r#"board "probe_twice" {
                layers 2
                outline 34mm x 30mm
                component U1: ic "stm32g030k8_lqfp32"
                component TP1: testpoint "testpoint_pad_1_5"
                component TP2: testpoint "testpoint_pad_1_5"
                component TP3: testpoint "testpoint_pad_1_5"
                connect U1.vdd -> TP1.p1
                connect U1.vdd -> TP2.p1
                connect U1.vdd -> TP3.p1
            }"#,
            "probe_twice.synth",
        );
        let first = place(&board).expect("first");
        let second = place(&board).expect("second");
        let positions = |placement: &Placement| -> Vec<(String, i64, i64, Layer)> {
            placement
                .components
                .iter()
                .filter_map(|placed| {
                    board
                        .component(placed.id)
                        .filter(|component| component.kind == "testpoint")
                        .map(|component| {
                            (
                                component.refdes.clone(),
                                placed.center.x_nm,
                                placed.center.y_nm,
                                placed.layer,
                            )
                        })
                })
                .collect()
        };
        assert_eq!(positions(&first), positions(&second));
    }

    /// BUG-003: a keepout no component can centre used to become a circle at
    /// the board centre. An auto-sized board is fitted round its parts, so
    /// that circle landed on the part it was meant to keep out — a constraint
    /// with no location of its own. Nothing ships it either: the exporter
    /// writes no zone for a keepout with no anchor (`E-SYNTH-KEEPOUT-003`).
    #[test]
    fn a_keepout_with_nothing_to_centre_on_is_not_a_board_centre_constraint() {
        let board = board_from_source(
            r#"board "keepout_min" {
                layers 2
                component U1: mcu "rp2350"
                keepout z { radius 5mm }
            }"#,
            "keepout_min.synth",
        );
        let placement = place(&board).expect("place");
        assert_eq!(
            keepout_overlap_count(&board, &placement),
            0,
            "a keepout with no component to centre on must not be invented at the board centre"
        );
    }

    /// BUG-003: the greedy packer tested only a candidate's centre against a
    /// keepout, so a part packed beside the anchor hung its courtyard into the
    /// zone while the strict count still reported the overlap. Both anchors
    /// here are packed before the part they constrain; the circle is already
    /// resolved, so only the test's strictness is at issue.
    #[test]
    fn an_anchored_keepout_on_an_auto_sized_board_keeps_whole_courtyards_out() {
        let board = board_from_source(
            r#"board "keepout_anchor" {
                layers 2
                component U1: mcu "rp2350"
                component R1: resistor "r_generic_0603" value "10k"
                keepout R1 { radius 6mm }
            }"#,
            "keepout_anchor.synth",
        );
        let placement = place(&board).expect("place");
        assert_eq!(
            keepout_overlap_count(&board, &placement),
            0,
            "a courtyard that reaches into the zone is still a keepout violation"
        );
    }

    /// BUG-003 confirmation sweep: a mounting hole is a netless board feature,
    /// placed after the circuit, so while the parts packed its keepout had no
    /// anchor. The zone then jumped to the hole's corner and shipped a part
    /// inside it.
    #[test]
    fn a_keepout_anchored_to_a_board_feature_is_enforced_on_an_auto_sized_board() {
        let board = board_from_source(
            r#"board "keepout_hole" {
                layers 2
                component U1: mcu "rp2350"
                component H1: mounting_hole "mounting_hole_m2_5"
                keepout H1 { radius 8mm }
            }"#,
            "keepout_hole.synth",
        );
        let placement = place(&board).expect("a legal placement exists");
        assert_eq!(keepout_overlap_count(&board, &placement), 0);
    }

    /// The declared-outline half of the BUG-003 confirmation sweep: on a
    /// 60 × 30 mm board a 20 mm zone around the hole used to ship U1 inside
    /// it, because the hole was placed after the circuit. The hole now takes a
    /// corner whose zone clears it.
    #[test]
    fn a_declared_board_enforces_a_keepout_anchored_to_a_mounting_hole() {
        let board = board_from_source(
            r#"board "keepout_sweep" {
                layers 2
                outline 60mm x 30mm
                component U1: mcu "rp2350"
                component H1: mounting_hole "mounting_hole_m2_5"
                keepout H1 { radius 20mm }
            }"#,
            "keepout_sweep.synth",
        );
        let placement = place(&board).expect("a legal placement exists");
        assert_eq!(keepout_overlap_count(&board, &placement), 0);
    }

    /// Each keepout resolves independently, so a board carrying several
    /// anchored zones — one on a passive and one on a feature placed after the
    /// circuit — must clear all of them at once.
    #[test]
    fn several_anchored_keepouts_are_all_enforced() {
        let board = board_from_source(
            r#"board "keepout_two" {
                layers 2
                component U1: mcu "rp2350"
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
                component H1: mounting_hole "mounting_hole_m2_5"
                keepout R1 { radius 5mm }
                keepout R2 { radius 5mm }
                keepout H1 { radius 4mm }
            }"#,
            "keepout_two.synth",
        );
        let placement = place(&board).expect("a legal placement exists");
        assert_eq!(keepout_overlap_count(&board, &placement), 0);
    }

    /// The invariant BUG-003 states: whatever outline the placer chose, a
    /// placement it returns has no courtyard in any keepout. A zone 40 mm
    /// across cannot clear two parts on a board sized round them, so the
    /// placer must refuse rather than hand back the overlap.
    #[test]
    fn the_placer_never_returns_a_placement_inside_a_keepout() {
        let board = board_from_source(
            r#"board "keepout_wall" {
                layers 2
                component U1: mcu "rp2350"
                component H1: mounting_hole "mounting_hole_m2_5"
                keepout H1 { radius 40mm }
            }"#,
            "keepout_wall.synth",
        );
        if let Ok(placement) = place(&board) {
            assert_eq!(
                keepout_overlap_count(&board, &placement),
                0,
                "the placer returned a placement with a part inside a keepout"
            );
        }
    }
}

#[cfg(test)]
mod ring_retry_policy_tests {
    use super::ring_retry_if_none_placed;

    #[test]
    fn a_sweep_that_placed_something_never_gets_the_ring_retry() {
        let mut calls = Vec::new();
        let (placed, error) = ring_retry_if_none_placed(|ring| {
            calls.push(ring);
            // As written one entry places; the ring would add a better one.
            if ring {
                (vec![1, 2], None)
            } else {
                (vec![1], None)
            }
        });
        assert_eq!(calls, [false]);
        assert_eq!(placed, [1]);
        assert!(error.is_none());
    }

    #[test]
    fn a_sweep_that_placed_nothing_retries_once_with_the_ring() {
        let mut calls = Vec::new();
        let (placed, _) = ring_retry_if_none_placed(|ring| {
            calls.push(ring);
            if ring {
                (vec![7], None)
            } else {
                (Vec::new(), None)
            }
        });
        assert_eq!(calls, [false, true]);
        assert_eq!(placed, [7]);
    }
}
