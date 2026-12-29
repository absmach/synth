// SPDX-License-Identifier: Apache-2.0

//! The canonical `Board` IR. Owned arena-indexed types with stable
//! ids that downstream stages (ERC, placement, routing, export) use
//! as the addressable model.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use synth_diagnostics::Span;
use synth_registry::Part;

use crate::modules::{BusBundle, ModuleDesc};
use crate::units::{Current, DielectricConstant, Impedance, Length, Voltage};

/// Stable identifier for a component within a single board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ComponentId(pub u32);

/// Identifier for a pin within a specific component. Indexes into
/// `Component::part.pins`; valid only relative to a [`ComponentId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PinId(pub u32);

/// Stable identifier for a net within a single board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NetId(pub u32);

/// The design's own floor for copper, whatever the manufacturer can make.
/// It only ever raises a limit; [`DesignLimits`] says what can be made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMinimum {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_width: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance: Option<Length>,
    /// Minimum copper-to-drilled-hole spacing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole_clearance: Option<Length>,
    /// Minimum copper-to-board-edge spacing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_clearance: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_diameter: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_drill: Option<Length>,
    /// Minimum copper ring around a drilled via.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annular_ring: Option<Length>,
    /// Minimum finished microvia diameter and drill, if the process uses them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microvia_diameter: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microvia_drill: Option<Length>,
}

impl DesignMinimum {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Manufacturing limits a design states itself, inline (`limits { … }`) or
/// in a manufacturer definition (`manufacturer "MyFab" { … }`). One left
/// out is taken from the default profile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignLimits {
    /// Narrowest track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_trace_width: Option<Length>,
    /// Smallest gap between copper of two nets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_clearance: Option<Length>,
    /// Smallest via, across its copper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_via_diameter: Option<Length>,
    /// Smallest drilled hole, of a via or of a part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_drill: Option<Length>,
    /// Narrowest ring of copper round a via's hole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_annular_ring: Option<Length>,
    /// Narrowest ring of copper round the plated hole of a part's lead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_pth_annular_ring: Option<Length>,
    /// Smallest gap from a hole's edge to copper of another net.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_hole_clearance: Option<Length>,
    /// Smallest gap from copper to the board edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_edge_clearance: Option<Length>,
}

impl DesignLimits {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Put each limit `over` states in place of this one's.
    pub fn overlay(&mut self, over: &Self) {
        let set = |own: &mut Option<Length>, other: Option<Length>| {
            if other.is_some() {
                *own = other;
            }
        };
        set(&mut self.min_trace_width, over.min_trace_width);
        set(&mut self.min_clearance, over.min_clearance);
        set(&mut self.min_via_diameter, over.min_via_diameter);
        set(&mut self.min_drill, over.min_drill);
        set(&mut self.min_annular_ring, over.min_annular_ring);
        set(&mut self.min_pth_annular_ring, over.min_pth_annular_ring);
        set(&mut self.min_hole_clearance, over.min_hole_clearance);
        set(&mut self.min_edge_clearance, over.min_edge_clearance);
    }

    /// Each limit by the name the source gives it, stated or not, in the
    /// order they are documented.
    #[must_use]
    pub fn entries(&self) -> [(&'static str, Option<Length>); 8] {
        [
            ("min_trace_width", self.min_trace_width),
            ("min_clearance", self.min_clearance),
            ("min_via_diameter", self.min_via_diameter),
            ("min_drill", self.min_drill),
            ("min_annular_ring", self.min_annular_ring),
            ("min_pth_annular_ring", self.min_pth_annular_ring),
            ("min_hole_clearance", self.min_hole_clearance),
            ("min_edge_clearance", self.min_edge_clearance),
        ]
    }
}

/// A manufacturer the source defines (`manufacturer "MyFab" { … }`), which a
/// board selects with `manufacturer "MyFab"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManufacturerDef {
    pub name: String,
    pub limits: DesignLimits,
    pub source_span: Span,
}

/// A named part of the board with limits of its own
/// (`area "underFPGA" { polygon …  limits { … } }`). Inside it each limit it
/// states replaces the board's, looser or stricter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitArea {
    pub name: String,
    /// The outline, in board coordinates: the frame of the part placements.
    pub polygon: Vec<(Length, Length)>,
    /// Copper layers the area covers; empty means every copper layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// The limits that hold inside the area. One left out is the board's.
    #[serde(default, skip_serializing_if = "DesignLimits::is_empty")]
    pub limits: DesignLimits,
    pub source_span: Span,
}

// Board coordinates are nanometres far inside what an f64 holds exactly.
#[allow(clippy::cast_precision_loss)]
impl LimitArea {
    /// Whether the area covers `layer`. `None` asks for copper that is on
    /// every layer, as a through via is.
    #[must_use]
    pub fn covers_layer(&self, layer: Option<&str>) -> bool {
        match layer {
            Some(layer) if !self.layers.is_empty() => self.layers.iter().any(|own| own == layer),
            _ => true,
        }
    }

    /// Whether the point lies inside the outline or on it.
    #[must_use]
    pub fn contains(&self, x_nm: i64, y_nm: i64) -> bool {
        let (px, py) = (x_nm as f64, y_nm as f64);
        let mut inside = false;
        for (a, b) in self.edges() {
            if (a.1 > py) != (b.1 > py) && px < (b.0 - a.0) * (py - a.1) / (b.1 - a.1) + a.0 {
                inside = !inside;
            }
        }
        inside || self.edge_distance_nm((px, py), (px, py)) <= 0.5
    }

    /// Whether a track from `start` to `end`, `reach_nm` to each side of its
    /// centre line, has any part in the area. A via is a track of no length
    /// with half its diameter as the reach. This is what KiCad's
    /// `intersectsArea` asks.
    #[must_use]
    pub fn meets(&self, start: (i64, i64), end: (i64, i64), reach_nm: i64) -> bool {
        if self.contains(start.0, start.1) || self.contains(end.0, end.1) {
            return true;
        }
        let start = (start.0 as f64, start.1 as f64);
        let end = (end.0 as f64, end.1 as f64);
        self.edge_distance_nm(start, end) <= reach_nm as f64
    }

    fn edges(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
        let point = |index: usize| {
            let (x, y) = self.polygon[index % self.polygon.len()];
            (x.0 as f64, y.0 as f64)
        };
        (0..self.polygon.len()).map(move |index| (point(index), point(index + 1)))
    }

    /// The least distance from the segment to the outline.
    fn edge_distance_nm(&self, start: (f64, f64), end: (f64, f64)) -> f64 {
        self.edges()
            .map(|edge| segment_distance((start, end), edge))
            .fold(f64::INFINITY, f64::min)
    }
}

/// [`Board::area_limits_for`] over a list of areas, for a consumer that
/// carries the areas without the board.
#[must_use]
pub fn area_limits_for(
    areas: &[LimitArea],
    start: (i64, i64),
    end: (i64, i64),
    reach_nm: i64,
    layer: Option<&str>,
) -> DesignLimits {
    let mut held = DesignLimits::default();
    for area in areas {
        if area.limits.is_empty() || !area.covers_layer(layer) || !area.meets(start, end, reach_nm)
        {
            continue;
        }
        held.overlay(&area.limits);
    }
    held
}

impl DesignLimits {
    /// The narrowest ring these limits state for a via: the ring itself, or
    /// where they state a smallest via and a smallest hole and no ring, what
    /// that via leaves round that hole, when it is narrower than `board_nm`.
    /// `None` where they state neither, and the board's ring holds.
    #[must_use]
    pub fn via_ring_nm(&self, board_nm: i64) -> Option<i64> {
        self.min_annular_ring.map(|ring| ring.0).or_else(|| {
            let (via, hole) = (self.min_via_diameter?, self.min_drill?);
            Some(((via.0 - hole.0) / 2).min(board_nm))
        })
    }
}

/// The least distance between two segments.
fn segment_distance(first: ((f64, f64), (f64, f64)), second: ((f64, f64), (f64, f64))) -> f64 {
    type At = (f64, f64);
    // Which side of the line from `from` to `to` the point is on.
    let side = |from: At, to: At, point: At| {
        (to.0 - from.0) * (point.1 - from.1) - (to.1 - from.1) * (point.0 - from.0)
    };
    let (first_start, first_end) = (
        side(second.0, second.1, first.0),
        side(second.0, second.1, first.1),
    );
    let (second_start, second_end) = (
        side(first.0, first.1, second.0),
        side(first.0, first.1, second.1),
    );
    // Each segment's ends lie on opposite sides of the other: they cross.
    if (first_start > 0.0) != (first_end > 0.0)
        && (second_start > 0.0) != (second_end > 0.0)
        && first_start != first_end
        && second_start != second_end
    {
        return 0.0;
    }
    let to_segment = |point: At, (start, end): (At, At)| {
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let length = dx * dx + dy * dy;
        let along = if length > 0.0 {
            (((point.0 - start.0) * dx + (point.1 - start.1) * dy) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (point.0 - start.0 - along * dx).hypot(point.1 - start.1 - along * dy)
    };
    to_segment(first.0, second)
        .min(to_segment(first.1, second))
        .min(to_segment(second.0, first))
        .min(to_segment(second.1, first))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub name: String,
    pub layers: u32,
    pub manufacturer: Option<String>,
    /// Optional revision tag (`revision "A"`), carried into the
    /// schematic title block, which by convention displays the
    /// revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Design-authority company (`company "…"`), carried into the
    /// schematic title block's Company field. Distinct from
    /// `manufacturer` (who builds the board).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    /// Recorded waivers (`waive "CODE" "target" "reason"`) and overrides
    /// (`override "CODE" "parts" "reason"`), in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waivers: Vec<Waiver>,
    /// Board-level claims (`claim "iec61508_sil3"`). Kept in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<Claim>,
    /// Requested schematic page size (`schematic { paper = "A4" }`).
    ///
    /// `None` means the author did not ask, and the layout defaults to A4.
    /// This is the page's *floor*: the layout still enlarges the sheet when
    /// content does not fit, but never compacts below the requested size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schematic_paper: Option<SchematicPaper>,
    /// What to do when the content does not fit the requested page
    /// (`schematic { overflow = … }`). `None` means
    /// [`SchematicOverflow::Grow`], the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schematic_overflow: Option<SchematicOverflow>,
    /// Least courtyard-to-courtyard gap between any two parts, in nanometres
    /// (`placement { spacing = 2.0mm }`, or `export-kicad --spacing`). `None`
    /// leaves the placer's own clearances untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_spacing_nm: Option<i64>,
    /// The smallest copper the design allows (`minimum { … }`). The stricter
    /// of this and the manufacturer's own limit holds.
    #[serde(default, skip_serializing_if = "DesignMinimum::is_empty")]
    pub minimum: DesignMinimum,
    /// The manufacturing limits the design states for itself
    /// (`limits { … }`). They hold where the board names no manufacturer; a
    /// named manufacturer's own limits win over them.
    #[serde(default, skip_serializing_if = "DesignLimits::is_empty")]
    pub limits: DesignLimits,
    /// Manufacturers the source defines (`manufacturer "MyFab" { … }`), in
    /// source order, the board's own file and the files it imports alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manufacturer_defs: Vec<ManufacturerDef>,
    /// Named parts of the board with limits of their own (`area "…" { … }`),
    /// in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<LimitArea>,
    pub components: Vec<Component>,
    pub nets: Vec<Net>,
    pub diff_pairs: Vec<DiffPair>,
    /// Free-text design notes (`notes "Title" { … }`), in source
    /// order. Rendered on the schematic as titled text blocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// Connector pin legends (`legends on|off`, default off): when
    /// true, board-edge connectors get a compact generated pinout
    /// legend on the schematic. Schematic-quality plan Phase A3 —
    /// the reference sheet carries a one-line prose note instead of
    /// a per-pin dump, so legends are opt-in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legends: bool,
    /// Board-level silkscreen/fab label control (`labels on|off`, default
    /// on): when off, the PCB exporter suppresses the reference-designator
    /// and value text it adds to footprints. Text the library footprint
    /// itself owns (silk lines, courtyard outlines) is untouched
    /// (absmach/synth#374).
    #[serde(default)]
    pub labels: bool,
    pub keepouts: Vec<Keepout>,
    /// Pins declared intentionally unused (`no_connect U1.L9`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_connects: Vec<NoConnect>,
    /// Declared ground domains (`ground_domain AGND { … }`), each with its
    /// join and the signals that cross it (absmach/synth#464).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ground_domains: Vec<GroundDomain>,
    /// Copper fills on one net round the parts it joins
    /// (`pour "SHUNT_V" { around Q_VL, R_SH_V }`). Names stay unresolved
    /// here; validation resolves them and the PCB exporter draws the zones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pours: Vec<Pour>,
    /// Declared physical layer stack (`stackup { … }`). `None` when the
    /// design does not declare one; the exported board then keeps its fixed
    /// default thickness and carries no stackup section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stackup: Option<Stackup>,
    /// Fixed board rectangle (`outline 60mm x 30mm`), bottom-left at the
    /// board origin. `None` means Edge.Cuts is fitted round the placed parts,
    /// which is the historical behaviour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<BoardOutline>,
    /// Declared routing-constraint classes (`netclass "PWR" { … }`).
    /// Nets join a class via `class "PWR"` on their `net`, `power`,
    /// or `connect` statement; the PCB exporter emits one KiCad
    /// `net_class` per declared class with its member nets.
    pub netclasses: Vec<NetClass>,
    /// Declared buses (`bus "I2C0" (sda, scl)`), in declaration order.
    /// Exported to KiCad as buses plus `bus_alias` entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buses: Vec<BusBundle>,
    /// Declared modules, kept for tooling/inspection. Instantiation is
    /// resolved during lowering; nothing downstream needs the bodies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<ModuleDesc>,
    /// Declared `group` regions, in first-declaration order, with their
    /// optional header attributes (Phase D1): display `title`, box
    /// `color`, and pinned `region`. Components reference these by name
    /// via [`Component::group`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// Declared design variants (`variant "lite" { dnp U3 }`), in
    /// declaration order. Exported to KiCad's native design variants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<Variant>,
    /// Fabrication processes the board declares it needs
    /// (`requires via_in_pad`), deduplicated and in a stable order.
    ///
    /// A requirement, not a permission: it says the design cannot be built
    /// without the process, and the gate still has to find a manufacturer
    /// profile that offers it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub required_processes: BTreeSet<ProcessRequirement>,
    /// What the board must meet (`requirements { ... }`, ADR 0003). `None`
    /// when the design states none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<crate::requirements::Requirements>,
    pub source_span: Span,
}

/// The board rectangle a design declares, in integer nanometres.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardOutline {
    pub width: Length,
    pub height: Length,
    /// Why the size is fixed (`reason "<text>"`). `None` when the design did
    /// not state one; a stated reason suppresses `W-SYNTH-BOARD-004`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The declared shape. `width`/`height` are always its bounding box,
    /// so rectangle-era consumers keep working; a non-rectangle shape is
    /// what the placer containment, DRC and the Edge.Cuts exporter read.
    #[serde(default, skip_serializing_if = "BoardOutlineShape::is_rect")]
    pub shape: BoardOutlineShape,
    pub source_span: Span,
}

/// The shape of a declared board outline (`outline circle 25mm`,
/// `outline polygon (...) ...`). Defaults to the rectangle the original
/// `outline <w> x <h>` form declared, so boards written before shaped
/// outlines existed read back unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum BoardOutlineShape {
    #[default]
    Rect,
    Circle {
        diameter: Length,
    },
    RoundedRect {
        radius: Length,
    },
    Polygon {
        /// Vertices in board coordinates, in path order; the closing edge
        /// from the last back to the first is implicit.
        points: Vec<(Length, Length)>,
    },
}

impl BoardOutlineShape {
    #[must_use]
    pub fn is_rect(&self) -> bool {
        matches!(self, Self::Rect)
    }

    /// The spelling a diagnostic or report uses for this shape.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Rect => "rectangle",
            Self::Circle { .. } => "circle",
            Self::RoundedRect { .. } => "rounded rectangle",
            Self::Polygon { .. } => "polygon",
        }
    }
}

/// Segments per circle when a diameter is drawn as Edge.Cuts lines: fine
/// enough that the sagitta on a 25 mm disc is ~0.01 mm, inside any fab's
/// routing tolerance, coarse enough to keep the board file small.
pub const CIRCLE_SEGMENTS: usize = 72;

impl BoardOutline {
    /// The outline as polygon vertices in millimetres, for exporters and
    /// containment checks that work on points. `None` for a rectangle,
    /// whose corners are its bounding box.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn outline_points_mm(&self) -> Option<Vec<(f64, f64)>> {
        let to_mm = |l: Length| l.0 as f64 / 1_000_000.0;
        match &self.shape {
            BoardOutlineShape::Rect => None,
            BoardOutlineShape::Circle { diameter } => {
                let r = to_mm(*diameter) / 2.0;
                let (cx, cy) = (r, r);
                Some(
                    (0..CIRCLE_SEGMENTS)
                        .map(|i| {
                            let a = std::f64::consts::TAU * i as f64 / CIRCLE_SEGMENTS as f64;
                            (cx + r * a.cos(), cy + r * a.sin())
                        })
                        .collect(),
                )
            }
            BoardOutlineShape::RoundedRect { radius } => {
                let (w, h, r) = (to_mm(self.width), to_mm(self.height), to_mm(*radius));
                let mut pts = Vec::new();
                // Four quarter-circles, eight facets each, in path order.
                for (ccx, ccy, start) in [
                    (w - r, h - r, 0.0),
                    (r, h - r, std::f64::consts::FRAC_PI_2),
                    (r, r, std::f64::consts::PI),
                    (w - r, r, 3.0 * std::f64::consts::FRAC_PI_2),
                ] {
                    for i in 0..=8 {
                        let a = start + std::f64::consts::FRAC_PI_2 * f64::from(i) / 8.0;
                        pts.push((ccx + r * a.cos(), ccy + r * a.sin()));
                    }
                }
                Some(pts)
            }
            BoardOutlineShape::Polygon { points } => {
                Some(points.iter().map(|(x, y)| (to_mm(*x), to_mm(*y))).collect())
            }
        }
    }

    /// Whether the board-millimetre point `(x, y)` is inside this outline,
    /// at least `inset_mm` clear of its edge. The rectangle case is the
    /// bounding box shrunk by the inset; other shapes use their signed
    /// distance (circle/rounded-rect) or point-in-polygon plus edge
    /// distance (polygon).
    #[must_use]
    pub fn contains_point_mm(&self, x_mm: f64, y_mm: f64, inset_mm: f64) -> bool {
        let width_mm = self.width.to_mm();
        let height_mm = self.height.to_mm();
        match &self.shape {
            BoardOutlineShape::Rect => {
                x_mm >= inset_mm
                    && y_mm >= inset_mm
                    && x_mm <= width_mm - inset_mm
                    && y_mm <= height_mm - inset_mm
            }
            BoardOutlineShape::Circle { diameter } => {
                let r = diameter.to_mm() / 2.0 - inset_mm;
                r >= 0.0 && (x_mm - r - inset_mm).powi(2) + (y_mm - r - inset_mm).powi(2) <= r * r
            }
            BoardOutlineShape::RoundedRect { radius } => {
                let r = radius.to_mm();
                let cx = width_mm / 2.0;
                let cy = height_mm / 2.0;
                // Signed distance to a rounded box (iq): negative inside.
                let qx = (x_mm - cx).abs() - (width_mm / 2.0 - r);
                let qy = (y_mm - cy).abs() - (height_mm / 2.0 - r);
                let ax = qx.max(0.0);
                let ay = qy.max(0.0);
                let sdf = (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r;
                sdf <= -inset_mm
            }
            BoardOutlineShape::Polygon { points } => {
                let pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|(px, py)| (px.to_mm(), py.to_mm()))
                    .collect();
                point_in_polygon_mm(&pts, x_mm, y_mm)
                    && pts.iter().enumerate().all(|(i, a)| {
                        let b = &pts[(i + 1) % pts.len()];
                        point_segment_distance_mm(x_mm, y_mm, *a, *b) >= inset_mm
                    })
            }
        }
    }

    /// Whether every corner (and edge midpoint and centre) of the
    /// nanometre bounds lies inside this outline at the inset. Checking
    /// midpoints too keeps a concave polygon's notch from being jumped by
    /// an edge whose corners happen to sit in the two arms.
    #[must_use]
    #[allow(clippy::cast_precision_loss, clippy::similar_names)]
    pub fn rect_inside(
        &self,
        min_x_nm: i64,
        min_y_nm: i64,
        max_x_nm: i64,
        max_y_nm: i64,
        inset_nm: i64,
    ) -> bool {
        if self.shape.is_rect() {
            return min_x_nm >= inset_nm
                && min_y_nm >= inset_nm
                && max_x_nm <= self.width.0 - inset_nm
                && max_y_nm <= self.height.0 - inset_nm;
        }
        let to_mm = |nm: i64| nm as f64 / 1_000_000.0;
        let inset = to_mm(inset_nm);
        let (x0, y0, x1, y1) = (
            to_mm(min_x_nm),
            to_mm(min_y_nm),
            to_mm(max_x_nm),
            to_mm(max_y_nm),
        );
        let probes = [
            (x0, y0),
            (x1, y0),
            (x1, y1),
            (x0, y1),
            (f64::midpoint(x0, x1), y0),
            (f64::midpoint(x0, x1), y1),
            (x0, f64::midpoint(y0, y1)),
            (x1, f64::midpoint(y0, y1)),
            (f64::midpoint(x0, x1), f64::midpoint(y0, y1)),
        ];
        probes
            .iter()
            .all(|&(x, y)| self.contains_point_mm(x, y, inset))
    }
}

/// Even-odd point-in-polygon test in millimetres; points on an edge count
/// as inside (the caller's inset keeps real parts off the edge anyway).
fn point_in_polygon_mm(pts: &[(f64, f64)], x_mm: f64, y_mm: f64) -> bool {
    let mut inside = false;
    for i in 0..pts.len() {
        let (x1, y1) = pts[i];
        let (x2, y2) = pts[(i + 1) % pts.len()];
        if (y1 > y_mm) != (y2 > y_mm) && x_mm < (x2 - x1) * (y_mm - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

fn point_segment_distance_mm(x_mm: f64, y_mm: f64, start: (f64, f64), end: (f64, f64)) -> f64 {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let len2 = dx * dx + dy * dy;
    let frac = if len2 <= 0.0 {
        0.0
    } else {
        (((x_mm - start.0) * dx + (y_mm - start.1) * dy) / len2).clamp(0.0, 1.0)
    };
    let (px, py) = (start.0 + frac * dx, start.1 + frac * dy);
    ((x_mm - px).powi(2) + (y_mm - py).powi(2)).sqrt()
}

/// A fabrication process a board declares it cannot be built without.
///
/// Deliberately a closed set rather than free text. A misspelled
/// requirement that reached the router as an unknown string would read
/// exactly like a board that asked for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRequirement {
    /// The process must fill and cap a via drilled inside an SMD pad.
    /// At fine pitch this is the only escape the arithmetic leaves; on a
    /// process that cannot do it, the same copper is a solder-bridging
    /// defect.
    ViaInPad,
    /// The assembly house places parts on both sides of the board. A board
    /// that asks for it is placed with its parts split between top and bottom.
    DoubleSidedAssembly,
}

impl ProcessRequirement {
    /// Resolve the spelling a `requires` statement used.
    #[must_use]
    pub fn from_source(name: &str) -> Option<Self> {
        match name {
            "via_in_pad" => Some(Self::ViaInPad),
            "double_sided_assembly" => Some(Self::DoubleSidedAssembly),
            _ => None,
        }
    }

    /// The spelling a board writes, for diagnostics and round-tripping.
    #[must_use]
    pub const fn as_source(self) -> &'static str {
        match self {
            Self::ViaInPad => "via_in_pad",
            Self::DoubleSidedAssembly => "double_sided_assembly",
        }
    }

    /// Every requirement this build knows, for the "expected one of" list
    /// an unknown name is reported against.
    pub const ALL: &'static [Self] = &[Self::ViaInPad, Self::DoubleSidedAssembly];
}

/// A standard schematic page, selectable per design with
/// `schematic { paper = "…" }`.
///
/// Deliberately not the layout's `SheetSize`: that enum also carries a
/// `Custom { width_mm, height_mm }` variant produced by content
/// measurement, which is a result of layout rather than something an author
/// declares. Keeping the authored subset here means `synth-ir` stays free of
/// a dependency on the layout crate, and an unparseable paper size is a
/// parser error rather than a silently-ignored string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SchematicPaper {
    A5,
    A4,
    A3,
    A2,
    A1,
    A0,
}

impl SchematicPaper {
    /// Every accepted spelling, for diagnostics and the language reference.
    pub const ALL: [SchematicPaper; 6] = [
        SchematicPaper::A5,
        SchematicPaper::A4,
        SchematicPaper::A3,
        SchematicPaper::A2,
        SchematicPaper::A1,
        SchematicPaper::A0,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "A5" => Some(Self::A5),
            "A4" => Some(Self::A4),
            "A3" => Some(Self::A3),
            "A2" => Some(Self::A2),
            "A1" => Some(Self::A1),
            "A0" => Some(Self::A0),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::A5 => "A5",
            Self::A4 => "A4",
            Self::A3 => "A3",
            Self::A2 => "A2",
            Self::A1 => "A1",
            Self::A0 => "A0",
        }
    }
}

/// What a design does when its content does not fit the requested page.
///
/// `Grow` climbs the standard ladder first and only falls back to a
/// multi-sheet hierarchy once the biggest standard page is exhausted.
/// `Hierarchy` skips the growth entirely: the requested page is the page,
/// and anything that does not fit becomes more sheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchematicOverflow {
    Grow,
    Hierarchy,
}

impl SchematicOverflow {
    pub const ALL: [SchematicOverflow; 2] = [Self::Grow, Self::Hierarchy];

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "grow" => Some(Self::Grow),
            "hierarchy" | "hierarchical" | "sheets" => Some(Self::Hierarchy),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grow => "grow",
            Self::Hierarchy => "hierarchy",
        }
    }
}

/// A named design variant: the refdes left unpopulated in it, plus an
/// optional description. The schematic and layout are shared; only the
/// population differs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variant {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Refdes marked do-not-populate in this variant, in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dnp: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Component {
    pub id: ComponentId,
    pub refdes: String,
    /// User-declared kind from SynthSpec (`mcu`, `secure_element`, ...).
    /// Resolved against the registry; matches `part.kind` when the
    /// part exists.
    pub kind: String,
    /// Resolved registry part. `None` if the part id failed
    /// resolution (a diagnostic will have been emitted).
    pub part: Option<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Optional user-specified display value (`value "10k"`), used by
    /// the schematic emitter and BOM. Falls back to the part's MPN or
    /// id when absent.
    pub value: Option<String>,
    /// Do-not-populate: exports `(dnp yes)` on the KiCad symbol and
    /// leaves the part out of the BOM and pick-and-place. ERC still
    /// checks the part exactly like a populated one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dnp: bool,
    /// Structured component data beyond the display `value`, keyed by
    /// the canonical KiCad field name (`Tolerance`, `Voltage`,
    /// `Power`, `Dielectric`). Exported as hidden symbol properties.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement_hint: Option<PlacementConstraint>,
    /// How this package's pins leave it (`escape { … }`). `None` means the
    /// design did not say, and a dense grid array is escaped anyway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escape: Option<EscapeIntent>,
    /// Name of the `group` this component was declared inside — the
    /// sub-circuit an engineer would point at ("USB-C input"). `None`
    /// for components declared directly in the board body.
    ///
    /// Purely an annotation: it never affects connectivity, and refdes
    /// remain board-unique across groups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Name of the `sheet` block this component was declared inside —
    /// the hierarchical-sheet boundary (§P26). `None` for components
    /// declared directly in the board body. Like [`Self::group`],
    /// purely an annotation: it never affects connectivity, and
    /// refdes remain board-unique across sheets. A board large enough
    /// to overflow A2 splits on these boundaries at export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    pub source_span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementRegion {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Centre,
    TopEdge,
    BottomEdge,
    LeftEdge,
    RightEdge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementEdge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementSide {
    Above,
    Below,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementPriority {
    Soft,
    Hard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacementConstraint {
    pub region: Option<PlacementRegion>,
    pub edge: Option<PlacementEdge>,
    pub near: Option<String>,
    pub side: Option<PlacementSide>,
    /// Advisory KiCad footprint-origin target in board millimetres, converted
    /// by the placer to its courtyard-centre coordinate space. This remains a
    /// soft objective; it never pins a component or bypasses legalization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_origin_mm: Option<[f64; 2]>,
    pub priority: PlacementPriority,
}

impl Default for PlacementConstraint {
    fn default() -> Self {
        Self {
            region: None,
            edge: None,
            near: None,
            side: None,
            target_origin_mm: None,
            priority: PlacementPriority::Soft,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "NetWire")]
pub struct Net {
    pub id: NetId,
    /// User-declared name if available; otherwise auto-generated
    /// (`net_0`, `net_1`, ...) for traceability in diagnostics and
    /// the SynthJSON projection.
    ///
    /// Declared via `net "NAME" { … }`, `power "NAME" …`, or
    /// `connect … as "NAME"`.
    pub name: String,
    /// True when `name` is the `net_<n>` placeholder lowering gave a net the
    /// author never named. A declared name that happens to look like that
    /// placeholder (`as "net_7"`) has this false. Always written, so a
    /// declared `net_7` is not read back as the placeholder.
    pub auto_named: bool,
    pub endpoints: Vec<NetEndpoint>,
    /// Netclass this net is joined to (`class "PWR"` on the `net`,
    /// `power`, or `connect` statement). Must name a declared
    /// `netclass`; unknown names are reported at lowering
    /// (`E-SYNTH-NAME-006`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netclass: Option<String>,
    /// Declared nominal rail voltage (`power "NAME" <voltage>`), in
    /// integer microvolts. Power-domain inference prefers this over
    /// pin-name heuristics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage: Option<Voltage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetEndpoint {
    pub component: ComponentId,
    pub pin: PinId,
    pub source_span: Span,
}

/// Differential pair declaration. The `positive`/`negative` strings
/// are the net *names* as written in source. When those names match
/// declared nets (`net "USB_DP" { … }`, `connect … as "USB_DP"`),
/// lowering resolves them to [`NetId`]s in `positive_net` /
/// `negative_net`; legacy designs without named nets leave them
/// `None` and validation falls back to endpoint-name matching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffPair {
    pub positive: String,
    pub negative: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub positive_net: Option<NetId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_net: Option<NetId>,
    pub impedance: Option<Impedance>,
    /// Length the two halves may differ by.
    ///
    /// Without one the router reports skew but has nothing to measure it
    /// against, so a declared tolerance is the only way a design can say
    /// whether a pair is acceptable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_skew: Option<Length>,
    /// How hard the router should work to keep the halves coupled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub couple: Option<Couple>,
    pub source_span: Span,
}

/// How hard the router should try to route a differential pair as a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Couple {
    /// Route both halves however they route.
    Loose,
    /// Prefer a coupled run, even at the cost of not routing.
    Tight,
}

impl Couple {
    #[must_use]
    pub fn parse(mode: &str) -> Option<Self> {
        match mode.to_ascii_lowercase().as_str() {
            "loose" => Some(Self::Loose),
            "tight" => Some(Self::Tight),
            _ => None,
        }
    }
}

/// A recorded waiver for one diagnostic code on one target, with its reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiver {
    pub code: String,
    pub target: String,
    pub reason: String,
    /// Written `override "CODE" "parts" "reason"`: the author accepts one
    /// blocking finding of the board check between the parts named.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overrides: bool,
    pub source_span: Span,
}

/// A board-level safety or reliability claim, with the author's
/// `experimental` marker. Validation decides whether Synth can support it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub name: String,
    #[serde(default)]
    pub experimental: bool,
    pub source_span: Span,
}

/// A free-text design note (`notes "Title" { "line" … }`) with the
/// `group` it was declared inside, if any, and the `sheet` block it
/// was declared inside, if any (for per-sheet placement).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub title: String,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    pub source_span: Span,
}

/// A declared ground domain: its ground net, the one part that joins it to
/// another ground, and the signals that cross its boundary (absmach/synth#464).
/// Names stay unresolved here; validation resolves and judges them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundDomain {
    pub net: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crossings: Vec<GroundCrossing>,
    pub source_span: Span,
}

/// A copper fill on one net.
///
/// The region is given one of two ways. With `around`, it is the bounding box
/// of the named parts' pads on `net`, grown by `margin`, on each of `layers`
/// (empty means the top copper); that fill connects solidly to every pad of
/// the net inside it, so the copper between those pads keeps its width
/// wherever the router necked a track down. With `polygon`, it is that
/// polygon, in board coordinates, on each of `layers`: the way one copper
/// layer is split between supplies.
///
/// Either way it is poured after routing. Exactly one of `around` and
/// `polygon` is non-empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pour {
    pub net: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub around: Vec<String>,
    /// The region's vertices in order, in board coordinates: the frame part
    /// placements and a keepout's `at` use, not shifted by anything. The
    /// last vertex joins the first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub polygon: Vec<(Length, Length)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<Length>,
    pub source_span: Span,
}

impl Pour {
    /// The polygon's vertices in millimetres. Empty for an `around` pour.
    #[must_use]
    pub fn polygon_mm(&self) -> Vec<(f64, f64)> {
        self.polygon
            .iter()
            .map(|(x, y)| (x.to_mm(), y.to_mm()))
            .collect()
    }
}

/// A signal declared to cross a ground domain boundary, and how its return
/// current crosses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundCrossing {
    pub net: String,
    pub stitch: GroundStitch,
    pub source_span: Span,
}

/// How a crossing signal's return current gets across the boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "refdes", rename_all = "snake_case")]
pub enum GroundStitch {
    /// The signal is routed over the domain's join.
    Join,
    /// A part (a stitching capacitor) between the two grounds.
    Part(String),
}

/// A pin the design declares intentionally unused (`no_connect U1.L9`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoConnect {
    pub refdes: String,
    pub pin: String,
    pub source_span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keepout {
    pub name: String,
    pub radius: Option<Length>,
    /// Component refdes whose placed centre anchors the zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    /// Explicit board coordinate, in millimetres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(Length, Length)>,
    /// Copper layers the rule area covers; empty means every copper layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// Nets whose copper the keepout lets through (`allow "TMDS_D2+"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_nets: Vec<String>,
    pub source_span: Span,
}

/// The board's physical layers in the order written, outermost copper first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stackup {
    pub layers: Vec<StackupLayer>,
    pub source_span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StackupLayer {
    Copper {
        thickness: Length,
        source_span: Span,
    },
    Insulator {
        thickness: Length,
        er: DielectricConstant,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        material: Option<String>,
        /// Dielectric loss tangent retained from the fabrication stackup.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loss_tangent: Option<f64>,
        source_span: Span,
    },
}

impl StackupLayer {
    pub fn thickness(&self) -> Length {
        match self {
            Self::Copper { thickness, .. } | Self::Insulator { thickness, .. } => *thickness,
        }
    }

    pub fn is_copper(&self) -> bool {
        matches!(self, Self::Copper { .. })
    }
}

impl Stackup {
    pub fn copper_count(&self) -> usize {
        self.layers.iter().filter(|l| l.is_copper()).count()
    }

    pub fn total_thickness(&self) -> Length {
        Length(self.layers.iter().map(|l| l.thickness().0).sum())
    }
}

/// A declared `group` region and its optional header attributes
/// (schematic-quality plan Phase D1).
///
/// The name is the identifier components reference; `title` is what a
/// reader sees when the two differ. `color` overrides the schematic
/// box hue, and `region` pins the region to a page quadrant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<PlacementRegion>,
    pub source_span: Span,
}

impl Group {
    /// The text a caption should show: the title when set, else the
    /// identifier.
    #[must_use]
    pub fn display_title(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }
}

/// A named routing-constraint class with optional default trace
/// width and clearance rules, in integer base units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetClass {
    pub name: String,
    pub trace_width: Option<Length>,
    pub clearance: Option<Length>,
    /// Explicit schematic hue (`color "#c2410c"`), as RGB. `None`
    /// falls back to the fixed palette / hashed hue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// Single-ended characteristic impedance target (`impedance 50ohm`),
    /// checked against the routed geometry on the stackup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impedance: Option<Impedance>,
    /// Current the class's nets carry (`current 1.5A`), checked against the
    /// routed width via the IPC-2221 ampacity curve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Current>,
    /// Finished via diameter and drill for this class's nets
    /// (`via_diameter 0.6mm`, `via_drill 0.3mm`), written into the exported
    /// KiCad net class and honoured by a router that reads one.
    ///
    /// `None` keeps the exporter's default. The escape arithmetic in
    /// `synth_router::escape` sizes the *smallest* via a process permits,
    /// which answers whether a package can escape at all; this is the via
    /// the board asks to be routed with, which is a different question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_diameter: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_drill: Option<Length>,
    /// Give the class's nets a copper plane (`plane`): the exporter floods a
    /// zone for each member net on the plane layers too, not only for ground.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plane: bool,
    /// The copper layers the plane fills (`plane "In1.Cu"`), KiCad names.
    /// Empty leaves the choice to the exporter. A supply fills the inner
    /// layers named; a ground fills every one, faces included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plane_layers: Vec<String>,
    /// Maximum routed length for the class's nets (`max_length 50mm`), checked
    /// against the routed copper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<Length>,
    /// Length the class's nets may differ from each other (`max_skew 1mm`), a
    /// bus/group length-match budget checked across the class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_skew: Option<Length>,
    /// How fast the class's nets switch (`edge_rate slow`). `None` is the
    /// unknown case and is treated as fast: a generic output pin can carry a
    /// fast edge, so only a class that says `slow` is not given a return via, and
    /// its layer change is a warning. Used by `synth_drc::return_path_critical_net_names`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_rate: Option<EdgeRate>,
    /// Copper layers the class's nets may be routed on (`layers "F.Cu"`),
    /// KiCad names. Empty means every copper layer. The export writes it as a
    /// custom DRC rule, the router honours it, and routed copper off these
    /// layers is a blocking DRC violation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// Working voltage of the class's nets (`voltage 12v`). Overrides the
    /// inferred rail voltage for voltage-aware clearance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage: Option<Voltage>,
    /// `Some(true)` for `protected`, `Some(false)` for `unprotected`, `None`
    /// to infer: an input-connector rail is unprotected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected: Option<bool>,
    /// Length the router tunes every member to (`target_length 42mm`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_length: Option<Length>,
    /// The member net the others are tuned to (`reference "DQS_P"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_reference: Option<String>,
    pub source_span: Span,
}

/// The edge rate a netclass declares (`edge_rate slow`, `medium` or `fast`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeRate {
    Fast,
    /// Edges no faster than the 0.3 ns the declaration is made against, so the
    /// return-via window is a fraction of the wavelength at the edge's knee and
    /// not one dielectric height. The net still needs a return via.
    Medium,
    Slow,
}

impl EdgeRate {
    /// Parse `slow`, `medium` or `fast`, case-insensitively.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "fast" => Some(Self::Fast),
            "medium" => Some(Self::Medium),
            "slow" => Some(Self::Slow),
            _ => None,
        }
    }
}

impl NetClass {
    /// Whether the class pins its nets to outer copper only, where
    /// controlled impedance is derived as microstrip.
    #[must_use]
    pub fn outer_layers_only(&self) -> bool {
        !self.layers.is_empty()
            && self
                .layers
                .iter()
                .all(|layer| layer == "F.Cu" || layer == "B.Cu")
    }
}

/// A `Net` as it is read: `auto_named` is missing from data written before
/// the flag existed, when `net_<n>` was how the placeholder was told apart.
#[derive(Deserialize)]
struct NetWire {
    id: NetId,
    name: String,
    #[serde(default)]
    auto_named: Option<bool>,
    endpoints: Vec<NetEndpoint>,
    #[serde(default)]
    netclass: Option<String>,
    #[serde(default)]
    voltage: Option<Voltage>,
}

impl From<NetWire> for Net {
    fn from(w: NetWire) -> Self {
        let auto_named = w.auto_named.unwrap_or_else(|| {
            w.name
                .strip_prefix("net_")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        Net {
            id: w.id,
            name: w.name,
            auto_named,
            endpoints: w.endpoints,
            netclass: w.netclass,
            voltage: w.voltage,
        }
    }
}

impl NetClass {
    /// Via geometry a class that declares none is exported with.
    ///
    /// What the exporter wrote for every class on every board before
    /// `via_diameter` / `via_drill` existed. It lives here rather than in the
    /// exporter so the stage that checks a via against the process floor and
    /// the stage that writes it cannot disagree about what an undeclared
    /// class means.
    pub const DEFAULT_VIA_DIAMETER: Length = Length(600_000);
    pub const DEFAULT_VIA_DRILL: Length = Length(300_000);

    /// The via diameter this class is exported with, declared or default.
    #[must_use]
    pub fn effective_via_diameter(&self) -> Length {
        self.via_diameter.unwrap_or(Self::DEFAULT_VIA_DIAMETER)
    }

    /// The via drill this class is exported with, declared or default.
    #[must_use]
    pub fn effective_via_drill(&self) -> Length {
        self.via_drill.unwrap_or(Self::DEFAULT_VIA_DRILL)
    }

    /// Copper between the drill wall and the pad edge, in nanometres.
    ///
    /// Negative when the declared diameter does not clear its own drill,
    /// which is a via with no copper rather than a thin one.
    #[must_use]
    pub fn annular_ring_nm(&self) -> i64 {
        (self.effective_via_diameter().0 - self.effective_via_drill().0) / 2
    }

    /// Whether either half of the via geometry was declared.
    ///
    /// A class that declared neither is not making a claim about its vias,
    /// so the process check has nothing to judge.
    #[must_use]
    pub fn declares_via_geometry(&self) -> bool {
        self.via_diameter.is_some() || self.via_drill.is_some()
    }
}

/// Escape engine for a package's pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscapeMethod {
    /// Route out between the pads, in the channels they leave.
    Channel,
    /// Drop a via inside each pad and route away underneath. The only
    /// method a fully populated fine-pitch array leaves open.
    Underpad,
    /// For a two-row fine-pitch connector: a short stub from each pad into
    /// the channel between the rows, to a microvia on a staggered grid there
    /// (absmach/synth#433). No via lands in a pad.
    ConnectorDogbone,
}

impl EscapeMethod {
    /// Resolve the spelling an `escape { method … }` used.
    #[must_use]
    pub fn from_source(name: &str) -> Option<Self> {
        match name {
            "channel" => Some(Self::Channel),
            "underpad" => Some(Self::Underpad),
            "connector_dogbone" => Some(Self::ConnectorDogbone),
            _ => None,
        }
    }

    /// The spelling a board writes, which is also the engine's own.
    #[must_use]
    pub const fn as_source(self) -> &'static str {
        match self {
            Self::Channel => "channel",
            Self::Underpad => "underpad",
            Self::ConnectorDogbone => "connector_dogbone",
        }
    }

    /// Every method this build knows, for an unknown name's error.
    pub const ALL: &'static [Self] = &[Self::Channel, Self::Underpad, Self::ConnectorDogbone];
}

/// What a component's `escape { … }` block asked for.
///
/// `off` and a method are not contradictory in the grammar, so a board can
/// say both; `off` wins, because refusing to escape a package is the
/// stronger statement and silently escaping it anyway would be the worse
/// failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapeIntent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<EscapeMethod>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    pub source_span: Span,
}

impl Component {
    /// Look up a pin by name on the resolved part.
    pub fn find_pin(&self, name: &str) -> Option<(PinId, &synth_registry::Pin)> {
        let part = self.part.as_ref()?;
        // Datasheet-style pin names are often written as aliases such as
        // `GPIO26/ADC0`.  The registry stores the canonical primary name,
        // so accept the first slash-separated alias while preserving the
        // original source spelling for diagnostics and round-tripping.
        let canonical = name.split('/').next().unwrap_or(name);
        let registry_alias = name.replace('/', "_");
        let idx = part
            .pins
            .iter()
            .position(|p| p.name == name || p.name == canonical || p.name == registry_alias)?;
        // u32 cast is bounded: parts cannot exceed registry-validated pin counts.
        Some((PinId(idx as u32), &part.pins[idx]))
    }

    /// This component's refdes for diagnostic messages: `` `U1` ``,
    /// or `` `U1` (group "Power") `` when declared inside a group, so
    /// a reader can locate the part's sub-circuit without tracing.
    pub fn describe(&self) -> String {
        match self.group.as_deref() {
            Some(group) => format!("`{}` (group \"{group}\")", self.refdes),
            None => format!("`{}`", self.refdes),
        }
    }

    /// One `refdes.pin` endpoint for diagnostic messages:
    /// `` `U1.vout` ``, or `` `U1.vout` (group "Power") `` when
    /// grouped. Prefer this over hand-formatting `` `{}.{}` `` so
    /// group context can never be silently dropped.
    pub fn describe_pin(&self, pin_name: &str) -> String {
        match self.group.as_deref() {
            Some(group) => format!("`{}.{pin_name}` (group \"{group}\")", self.refdes),
            None => format!("`{}.{pin_name}`", self.refdes),
        }
    }
}

impl Board {
    /// The limits the board's areas state for a track from `start` to `end`
    /// that reaches `reach_nm` to each side, on `layer` (`None` for a via,
    /// which is on every layer). Each limit is that of the last area stating
    /// it that the copper has any part in, as KiCad takes the last rule that
    /// matches; one no such area states is `None`, and the board's holds.
    #[must_use]
    pub fn area_limits_for(
        &self,
        start: (i64, i64),
        end: (i64, i64),
        reach_nm: i64,
        layer: Option<&str>,
    ) -> DesignLimits {
        area_limits_for(&self.areas, start, end, reach_nm, layer)
    }

    /// The source definition the board's `manufacturer` selects, if it names
    /// one. Names compare without regard to case, as the built-in profile
    /// names do.
    #[must_use]
    pub fn manufacturer_def(&self) -> Option<&ManufacturerDef> {
        let named = self.manufacturer.as_deref()?;
        self.manufacturer_defs
            .iter()
            .find(|def| def.name.eq_ignore_ascii_case(named))
    }

    pub fn component(&self, id: ComponentId) -> Option<&Component> {
        self.components.get(id.0 as usize)
    }

    pub fn net(&self, id: NetId) -> Option<&Net> {
        self.nets.get(id.0 as usize)
    }

    pub fn pin(&self, c: ComponentId, p: PinId) -> Option<&synth_registry::Pin> {
        self.component(c)?.part.as_ref()?.pins.get(p.0 as usize)
    }

    pub fn net_matches_name(&self, net: &Net, target: &str) -> bool {
        if net.name == target {
            return true;
        }
        net.endpoints.iter().any(|e| {
            let (Some(comp), Some(pin)) =
                (self.component(e.component), self.pin(e.component, e.pin))
            else {
                return false;
            };
            let refdes_pin = format!("{}_{}", comp.refdes.to_lowercase(), pin.name.to_lowercase());
            let dot_refdes_pin = format!("{}.{}", comp.refdes, pin.name);
            target.eq_ignore_ascii_case(&refdes_pin) || target.eq_ignore_ascii_case(&dot_refdes_pin)
        })
    }

    pub fn diff_pair_legs<'a>(&'a self, dp: &'a DiffPair) -> [(&'a str, Option<&'a Net>); 2] {
        let net_of = |resolved: Option<NetId>, name: &str| {
            resolved
                .and_then(|id| self.net(id))
                .or_else(|| self.nets.iter().find(|n| self.net_matches_name(n, name)))
        };
        [
            (dp.positive.as_str(), net_of(dp.positive_net, &dp.positive)),
            (dp.negative.as_str(), net_of(dp.negative_net, &dp.negative)),
        ]
    }

    pub fn impedance_legs(&self) -> impl Iterator<Item = (&Net, &Net, &DiffPair, Impedance)> {
        self.diff_pairs.iter().filter_map(|dp| {
            let [(_, Some(pos)), (_, Some(neg))] = self.diff_pair_legs(dp) else {
                return None;
            };
            Some((pos, neg, dp, dp.impedance?))
        })
    }

    pub fn declared_leg_geometry(
        &self,
        leg: &Net,
        default_gap: Length,
    ) -> Option<(Length, Length)> {
        Some((
            self.declared_trace_width(leg)?,
            self.declared_clearance(leg).unwrap_or(default_gap),
        ))
    }

    pub fn netclass_pair_geometry(
        &self,
        class: &str,
        default_gap: Length,
    ) -> Option<(Length, Length)> {
        let mut carried = self
            .impedance_legs()
            .filter(|(pos, neg, ..)| {
                pos.id != neg.id
                    && [pos, neg]
                        .iter()
                        .any(|leg| leg.netclass.as_deref() == Some(class))
            })
            .map(|(pos, neg, ..)| {
                let geometry = self.declared_leg_geometry(pos, default_gap)?;
                (self.declared_leg_geometry(neg, default_gap)? == geometry).then_some(geometry)
            });
        let first = carried.next()??;
        carried.all(|g| g == Some(first)).then_some(first)
    }

    fn declared_netclass(&self, net: &Net) -> Option<&NetClass> {
        let class = net.netclass.as_deref()?;
        self.netclasses.iter().find(|nc| nc.name == class)
    }

    pub fn declared_trace_width(&self, net: &Net) -> Option<Length> {
        self.declared_netclass(net)?.trace_width
    }

    pub fn declared_clearance(&self, net: &Net) -> Option<Length> {
        self.declared_netclass(net)?.clearance
    }

    /// A declared `group` by name, for header attributes (title,
    /// colour, pinned region).
    pub fn group(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }

    /// A refdes for diagnostic messages looked up by name:
    /// `` `U1` ``, or `` `U1` (group "Power") `` when grouped. Falls
    /// back to the bare refdes when it names no declared component.
    pub fn describe_refdes(&self, refdes: &str) -> String {
        match self.components.iter().find(|c| c.refdes == refdes) {
            Some(component) => component.describe(),
            None => format!("`{refdes}`"),
        }
    }

    /// Returns an iterator over `(NetId, &Net)` pairs that include a
    /// given endpoint. Used by ERC rules that need to inspect both
    /// sides of a connection.
    pub fn nets_containing(
        &self,
        component: ComponentId,
        pin: PinId,
    ) -> impl Iterator<Item = (NetId, &Net)> {
        self.nets.iter().filter_map(move |n| {
            if n.endpoints
                .iter()
                .any(|e| e.component == component && e.pin == pin)
            {
                Some((n.id, n))
            } else {
                None
            }
        })
    }
}
