// SPDX-License-Identifier: Apache-2.0

//! Abstract syntax tree for SynthSpec.
//!
//! Enum AST nodes are `#[non_exhaustive]` so callers must handle
//! additions explicitly. Structs are left ordinary so cross-crate
//! constructors work; new fields will be added in minor releases.
//!
//! Every node carries a [`Span`] for diagnostic provenance.
//!
//! AST types derive `serde::Serialize` and `serde::Deserialize` so the
//! same type acts as both the parser's output and the JSON ingestion
//! frontend's output. JSON in, JSON out, identical structure.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use synth_diagnostics::Span;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramAst {
    pub imports: Vec<ImportAst>,
    pub board: BoardAst,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportAst {
    pub path: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardAst {
    pub name: String,
    pub statements: Vec<StatementAst>,
    pub span: Span,
}

/// Statement node. The serde tag is `stmt` rather than `kind` to avoid a
/// JSON-shape collision with [`ComponentDeclAst::kind`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stmt", rename_all = "snake_case")]
#[non_exhaustive]
pub enum StatementAst {
    Layers(LayersStmt),
    Outline(OutlineStmt),
    Manufacturer(ManufacturerStmt),
    Revision(RevisionStmt),
    Waive(WaiveStmt),
    Claim(ClaimStmt),
    Company(CompanyStmt),
    Legends(LegendsStmt),
    Labels(LabelsStmt),
    Component(ComponentDeclAst),
    Variant(VariantDeclStmt),
    Connection(ConnectionAst),
    Net(NetDeclAst),
    Power(PowerDeclAst),
    Notes(NotesDeclAst),
    Module(ModuleDeclStmt),
    Interface(InterfaceDeclStmt),
    Bus(BusDeclStmt),
    Use(UseStmt),
    Bind(BindStmt),
    DiffPair(DiffPairStmt),
    Netclass(NetclassStmt),
    Keepout(KeepoutStmt),
    Group(GroupStmt),
    Sheet(SheetStmt),
    Schematic(SchematicStmt),
    Placement(PlacementStmt),
    Minimum(MinimumStmt),
    Limits(LimitsStmt),
    /// `area "underFPGA" { polygon … limits { … } }` — limits that hold
    /// inside a named part of the board.
    Area(AreaStmt),
    Stackup(StackupStmt),
    Requires(RequiresStmt),
    Requirements(RequirementsStmt),
    NoConnect(NoConnectStmt),
    GroundDomain(GroundDomainStmt),
    Pour(PourStmt),
}

impl StatementAst {
    pub fn span(&self) -> Span {
        match self {
            StatementAst::Layers(s) => s.span,
            StatementAst::Outline(s) => s.span,
            StatementAst::Manufacturer(s) => s.span,
            StatementAst::Revision(s) => s.span,
            StatementAst::Waive(s) => s.span,
            StatementAst::Claim(s) => s.span,
            StatementAst::Company(s) => s.span,
            StatementAst::Legends(s) => s.span,
            StatementAst::Labels(s) => s.span,
            StatementAst::Component(s) => s.span,
            StatementAst::Variant(s) => s.span,
            StatementAst::Connection(s) => s.span,
            StatementAst::Net(s) => s.span,
            StatementAst::Power(s) => s.span,
            StatementAst::Notes(s) => s.span,
            StatementAst::Module(s) => s.span,
            StatementAst::Interface(s) => s.span,
            StatementAst::Bus(s) => s.span,
            StatementAst::Use(s) => s.span,
            StatementAst::Bind(s) => s.span,
            StatementAst::DiffPair(s) => s.span,
            StatementAst::Netclass(s) => s.span,
            StatementAst::Keepout(s) => s.span,
            StatementAst::Group(s) => s.span,
            StatementAst::Sheet(s) => s.span,
            StatementAst::Schematic(s) => s.span,
            StatementAst::Placement(s) => s.span,
            StatementAst::Minimum(s) => s.span,
            StatementAst::Limits(s) => s.span,
            StatementAst::Area(s) => s.span,
            StatementAst::Stackup(s) => s.span,
            StatementAst::Requires(s) => s.span,
            StatementAst::Requirements(s) => s.span,
            StatementAst::NoConnect(s) => s.span,
            StatementAst::GroundDomain(s) => s.span,
            StatementAst::Pour(s) => s.span,
        }
    }
}

/// A named sub-circuit: `group "USB-C input" { ... }`.
///
/// A group is an **annotation, not a scope**. Its statements are
/// lowered exactly as if they had been written directly in the board
/// body — refdes stay board-unique and a `connect` inside a group may
/// name any component on the board. Nesting the connections that cross
/// sub-circuits is the whole point: those are the ones that become
/// inter-sheet labels once a design is split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStmt {
    pub name: String,
    /// Optional attributes between the name and the body:
    /// `group "3.3V LDO" color "#c2410c" title "3.3 V regulator" { … }`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<GroupAttr>,
    pub statements: Vec<StatementAst>,
    pub span: Span,
}

/// A `group` header attribute (schematic-quality plan Phase D1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum GroupAttr {
    /// Explicit box hue (`color "#c2410c"`), overriding the
    /// deterministic palette colour.
    Color(String),
    /// Pin the region to a page quadrant (`region top_left`), reusing
    /// the placement-region vocabulary.
    Region(String),
    /// Display title when it should differ from the identifier.
    Title(String),
}

/// A hierarchical sheet block: `sheet "Power" { ... }`.
///
/// Lowering flattens a sheet's statements into the board exactly like
/// a [`GroupStmt`]: refdes stay board-unique and a `connect` inside a
/// sheet may name any component on the board. Each lowered component
/// records the innermost enclosing sheet name (alongside its group).
///
/// The sheet name is a **split boundary** (§P26): a board whose
/// single-sheet content overflows A2 and whose components span two or
/// more sheets exports as a KiCad hierarchy — one `.kicad_sch` per
/// sheet plus a root carrying sheet instances — with cross-sheet
/// signal nets carried on hierarchical labels. Small boards stay a
/// single sheet, so the annotation also just lets layout cluster per
/// sheet and reviewers read the intended split.
///
/// `import` files are implicit boundaries too: an imported file's
/// statements arrive wrapped in a sheet named after the file stem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetStmt {
    pub name: String,
    pub statements: Vec<StatementAst>,
    pub span: Span,
}

/// `placement { spacing = 2.0mm }` — board-level placement settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementStmt {
    /// Least courtyard-to-courtyard gap between any two parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<ValueWithUnit>,
    pub span: Span,
}

/// `minimum { trace_width 0.2mm via_diameter 0.8mm }` — the smallest copper the
/// design allows, on top of what the manufacturer can make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimumStmt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_width: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance: Option<ValueWithUnit>,
    /// Minimum copper-to-drilled-hole spacing, distinct from copper clearance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole_clearance: Option<ValueWithUnit>,
    /// Minimum copper-to-board-edge spacing, distinct from copper-to-copper clearance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_clearance: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_diameter: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_drill: Option<ValueWithUnit>,
    /// Minimum copper ring around a drilled via.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annular_ring: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microvia_diameter: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microvia_drill: Option<ValueWithUnit>,
    pub span: Span,
}

/// `schematic { paper = "A4" }` — page settings for the rendered sheet.
///
/// A block rather than a bare `paper "A4"` statement so that further page
/// concerns (orientation, a fill-ratio threshold) have somewhere to live
/// without a second top-level keyword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchematicStmt {
    /// Requested page size, already validated against the accepted set by
    /// the parser so lowering never has to re-parse a free-form string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paper: Option<SchematicPaperAst>,
    /// What to do when the content does not fit, validated by the parser
    /// like `paper` so a bad value is reported where it was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow: Option<SchematicOverflowAst>,
    pub span: Span,
}

/// The shape an `outline` statement declares. The rectangle is the
/// original form; the others make a non-rectangular board a statement of
/// the design source rather than a polygon hand-written into a sidecar:
///
/// - `outline 60mm x 30mm` — a fixed rectangle;
/// - `outline circle 25mm` — a disc of that diameter;
/// - `outline rounded_rect 60mm x 30mm radius 3mm` — a rectangle whose
///   corners are quarter-circles of that radius;
/// - `outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm) ...` — any
///   closed polygon, vertices in path order (the closing edge from the
///   last vertex back to the first is implicit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OutlineKindAst {
    Rect {
        width: ValueWithUnit,
        height: ValueWithUnit,
    },
    Circle {
        diameter: ValueWithUnit,
    },
    RoundedRect {
        width: ValueWithUnit,
        height: ValueWithUnit,
        radius: ValueWithUnit,
    },
    Polygon {
        /// `(x, y)` vertices in board millimetres as written, in path order.
        points: Vec<(ValueWithUnit, ValueWithUnit)>,
    },
}

/// `outline ...` — a fixed board shape, bottom-left of its bounding box at
/// the board origin (for a polygon, its vertices are board coordinates as
/// written). Absent means the exporter fits Edge.Cuts round the placed parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineStmt {
    pub kind: OutlineKindAst,
    /// The stated reason for the fixed size (`reason "<text>"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub span: Span,
}

/// `stackup { copper 0.035mm insulator 0.2mm er 4.2 copper 0.035mm }` — the
/// board's physical layers in order, outermost copper first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackupStmt {
    pub layers: Vec<StackupLayerAst>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum StackupLayerAst {
    Copper {
        thickness: ValueWithUnit,
        span: Span,
    },
    Insulator {
        thickness: ValueWithUnit,
        /// Relative permittivity as written (`4.2`), kept as a literal like
        /// [`ValueWithUnit::literal`] so no float rounding happens in the AST.
        er: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        material: Option<String>,
        /// Dielectric loss tangent as written (for example `0.02`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loss_tangent: Option<String>,
        span: Span,
    },
}

/// How a design reacts to content that does not fit the requested page.
///
/// `Grow` walks the standard ladder (A4 → A3 → A2 → A1 → A0) and only then
/// splits into a hierarchy; `Hierarchy` splits as soon as the page is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchematicOverflowAst {
    Grow,
    Hierarchy,
}

impl SchematicOverflowAst {
    pub const ALL: [SchematicOverflowAst; 2] = [Self::Grow, Self::Hierarchy];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grow => "grow",
            Self::Hierarchy => "hierarchy",
        }
    }
}

/// A standard page size an author may request. Mirrors
/// `synth_ir::SchematicPaper`; the AST cannot depend on the IR crate, so
/// the two are converted during lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SchematicPaperAst {
    A5,
    A4,
    A3,
    A2,
    A1,
    A0,
}

impl SchematicPaperAst {
    pub const ALL: [SchematicPaperAst; 6] = [
        SchematicPaperAst::A5,
        SchematicPaperAst::A4,
        SchematicPaperAst::A3,
        SchematicPaperAst::A2,
        SchematicPaperAst::A1,
        SchematicPaperAst::A0,
    ];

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayersStmt {
    pub count: u32,
    pub span: Span,
}

/// `manufacturer "jlcpcb"` selects who builds the board. With a body,
/// `manufacturer "MyFab" { min_via_diameter 0.4mm }`, it defines a
/// manufacturer of that name instead and selects nothing: a board selects it
/// with the plain form, in the same file or in one that imports this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManufacturerStmt {
    pub name: String,
    /// The limits of a definition. `None` for a selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsBody>,
    pub span: Span,
}

/// The manufacturing limits a design states, as written between the braces
/// of `limits { … }` or of a `manufacturer "…" { … }` definition. Every one
/// is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_trace_width: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_clearance: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_via_diameter: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_drill: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_annular_ring: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_pth_annular_ring: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_hole_clearance: Option<ValueWithUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_edge_clearance: Option<ValueWithUnit>,
}

impl LimitsBody {
    /// The names a limits body accepts, in the order they are documented.
    pub const NAMES: [&'static str; 8] = [
        "min_trace_width",
        "min_clearance",
        "min_via_diameter",
        "min_drill",
        "min_annular_ring",
        "min_pth_annular_ring",
        "min_hole_clearance",
        "min_edge_clearance",
    ];

    /// The slot of the limit called `name`, or `None` for a name that is not
    /// a limit.
    pub fn slot(&mut self, name: &str) -> Option<&mut Option<ValueWithUnit>> {
        Some(match name {
            "min_trace_width" => &mut self.min_trace_width,
            "min_clearance" => &mut self.min_clearance,
            "min_via_diameter" => &mut self.min_via_diameter,
            "min_drill" => &mut self.min_drill,
            "min_annular_ring" => &mut self.min_annular_ring,
            "min_pth_annular_ring" => &mut self.min_pth_annular_ring,
            "min_hole_clearance" => &mut self.min_hole_clearance,
            "min_edge_clearance" => &mut self.min_edge_clearance,
            _ => return None,
        })
    }
}

/// `limits { min_via_diameter 0.4mm min_annular_ring 0.1mm }` — the
/// manufacturing limits the board itself states, used where it names no
/// manufacturer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsStmt {
    #[serde(flatten)]
    pub body: LimitsBody,
    pub span: Span,
}

/// A named part of the board with limits of its own:
///
/// ```synth
/// area "underFPGA" {
///   polygon (138.7mm, 206.3mm) (163.5mm, 206.3mm) (163.5mm, 230.5mm) (138.7mm, 230.5mm)
///   layers "F.Cu", "In2.Cu"
///   limits { min_clearance 0.1mm  min_drill 0.2mm }
/// }
/// ```
///
/// The polygon is in board millimetres, the frame of the part placements.
/// Inside it each limit the area states replaces the board's, looser or
/// stricter. `layers` left out means every copper layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaStmt {
    pub name: String,
    pub points: Vec<(ValueWithUnit, ValueWithUnit)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// The limits the area states. `None` for an area that only names a
    /// place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsBody>,
    pub span: Span,
}

impl AreaStmt {
    /// The limits an area may state: those of copper that lies in a place.
    /// The ring of a part's hole, the gap to a hole and the gap to the board
    /// edge are the board's alone.
    pub const LIMIT_NAMES: [&'static str; 5] = [
        "min_trace_width",
        "min_clearance",
        "min_via_diameter",
        "min_drill",
        "min_annular_ring",
    ];
}

/// A fabrication process the board declares it needs
/// (`requires via_in_pad`).
///
/// The capability is kept as written rather than resolved here: the
/// parser's job is to say what the source asked for, and naming a
/// process this build does not know about is a lowering diagnostic
/// with a span, not a parse failure that loses the rest of the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiresStmt {
    pub capability: String,
    pub span: Span,
}

/// What the board must meet (ADR 0003):
///
/// ```text
/// requirements {
///   supply usb 4.75V to 5.25V
///   ambient -20C to 70C assumed
///   size 50mm x 30mm
///   layers 2
///   must "ESD protection on the USB data lines"
/// }
/// ```
///
/// Values are kept as written; lowering converts and checks them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementsStmt {
    pub items: Vec<RequirementAst>,
    pub span: Span,
}

/// One line of a `requirements` block. `assumed` marks a value that was
/// inferred rather than stated by whoever owns the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequirementAst {
    /// `supply <name> <min> [to <max>]`: a power source and its full range.
    Supply {
        name: String,
        min: ValueWithUnit,
        max: ValueWithUnit,
        assumed: bool,
        span: Span,
    },
    /// `ambient <min> to <max>`: the operating air temperature.
    Ambient {
        min: ValueWithUnit,
        max: ValueWithUnit,
        assumed: bool,
        span: Span,
    },
    /// `size <w> x <h>`: the largest board allowed, either way round.
    /// `size about <w> x <h>`: the size the board aims for, which it may
    /// outgrow.
    Size {
        width: ValueWithUnit,
        height: ValueWithUnit,
        about: bool,
        assumed: bool,
        span: Span,
    },
    /// `size fit`: no size to keep to; the outline is fitted to the parts.
    SizeFit { assumed: bool, span: Span },
    /// `layers <n>`: the copper layer count the board must use.
    Layers {
        count: u32,
        assumed: bool,
        span: Span,
    },
    /// A v1 device requirement with an explicit stable ID.
    Device {
        id: String,
        #[serde(rename = "device_kind")]
        kind: String,
        part: String,
        count: u32,
        assumed: bool,
        span: Span,
    },
    /// Direct electrical connectivity between two named pins.
    Link {
        id: String,
        from: String,
        to: String,
        assumed: bool,
        span: Span,
    },
    /// `must "<text>"`: a requirement Synth cannot express as a number yet.
    Must {
        text: String,
        assumed: bool,
        span: Span,
    },
}

impl RequirementAst {
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Supply { span, .. }
            | Self::Ambient { span, .. }
            | Self::Size { span, .. }
            | Self::SizeFit { span, .. }
            | Self::Layers { span, .. }
            | Self::Device { span, .. }
            | Self::Link { span, .. }
            | Self::Must { span, .. } => *span,
        }
    }
}

/// Board revision tag, carried into the schematic title block
/// which by convention displays the revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionStmt {
    pub rev: String,
    pub span: Span,
}

/// A recorded waiver for one diagnostic code on one target, with the reason
/// the design accepts it (absmach/synth#546). The validator decides whether
/// the code is waivable; the AST only records what the author wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaiveStmt {
    pub code: String,
    pub target: String,
    pub reason: String,
    /// Written `override`, not `waive`: the author accepts a blocking
    /// finding of the board check, not a warning.
    #[serde(default)]
    pub overrides: bool,
    pub span: Span,
}

/// A board-level safety or reliability claim (`claim "iec61508_sil3"`), with
/// an optional `experimental` marker. Synth has no allow-list entry for a
/// functional-safety claim, so validation rejects it unless it is marked
/// experimental.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimStmt {
    pub name: String,
    #[serde(default)]
    pub experimental: bool,
    pub span: Span,
}

/// Design-authority company name, carried into the schematic title
/// block's Company field, which by convention names the design
/// authority. Unlike
/// `ManufacturerStmt` (who *builds* the board), this names who
/// *designed* it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyStmt {
    pub name: String,
    pub span: Span,
}

/// Connector pin legends (`legends on|off`, default off).
/// Schematic-quality plan Phase A3: generated per-pin connector
/// legends are opt-in — the reference sheet carries a one-line prose
/// note instead of a pin dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegendsStmt {
    pub enabled: bool,
    pub span: Span,
}

/// Board-level silkscreen/fab label control (`labels on|off`, default on).
/// When off, the PCB exporter suppresses the reference-designator and value
/// text *it* adds to footprints; text owned by the library footprint itself
/// (silk lines, court lines) is untouched (absmach/synth#374).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelsStmt {
    pub enabled: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentDeclAst {
    pub refdes: String,
    pub kind: String,
    /// `Some(mpn)` for concrete components (`component U1: mcu "rp2350"`),
    /// `None` for abstract components (introduced in Phase 2).
    pub part: Option<String>,
    /// Optional user-specified display value (`component R1: resistor "r_generic_0603" value "10k"`).
    /// Used for the schematic `Value` property and the BOM when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Do-not-populate (`component R7: resistor "r_generic_0603" dnp`).
    /// Exports `(dnp yes)` on the KiCad symbol and leaves the part
    /// out of the BOM and pick-and-place; ERC still checks it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dnp: bool,
    /// Structured component data beyond the display `value`, keyed by
    /// the canonical KiCad field name (`Tolerance`, `Voltage`,
    /// `Power`, `Dielectric`). Exported as hidden symbol properties so
    /// KiCad BOM tooling and the derating checks can read them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement_hint: Option<PlacementHintAst>,
    /// How this package's pins leave it (`escape { … }`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escape: Option<EscapeAst>,
    pub span: Span,
}

/// `escape { method underpad  layers "In1.Cu", "In2.Cu" }` on a component,
/// or `escape { off }` to leave a package to the general router.
///
/// A fine-pitch package is fanned out before routing whether or not it says
/// so — a 0.8 mm ball grid left to a maze router comes back with a stub on
/// every lane. This block is how a design overrides that: which engine, onto
/// which layers, or not at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapeAst {
    /// Escape engine (`channel`, `underpad`), as written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Copper layers the escape may route onto, as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// `off`: do not escape this package.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    pub span: Span,
}

/// A named design variant: `variant "lite" { dnp U3 }`.
///
/// Variants share one schematic and layout but differ in what is
/// populated. Exported to KiCad's native design variants: the project
/// file lists the name/description, and each affected symbol carries a
/// `(variant …)` block inside its `(instances …)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantDeclStmt {
    pub name: String,
    /// Optional human description (`variant "lite" description "…"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Refdes left unpopulated in this variant, in declaration order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dnp: Vec<String>,
    pub span: Span,
}

/// A free-text design note: `notes "Title" { "line one" "line two" }`.
///
/// Rendered on the schematic as a titled text block (§21.1): the
/// title at caption size, one run per line below it. A `notes` block
/// inside a `group` carries that group's name and renders beneath
/// the group; top-level notes stack at the sheet's bottom-left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotesDeclAst {
    pub title: String,
    #[serde(default)]
    pub lines: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementHintAst {
    /// Optional component reference designator for a board-level hint.
    /// Component-local hints leave this unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    pub attrs: Vec<PlacementHintAttr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlacementHintAttr {
    Region(String, Span),
    Edge(String, Span),
    Near(String, Span),
    Side(String, Span),
    Priority(String, Span),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionAst {
    pub from: EndpointAst,
    pub to: EndpointAst,
    /// Extra `->`-targets for one-to-many fanout
    /// (`connect U1.vout -> C3.p1, U2.vdd`), empty for a plain pair.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional: Vec<EndpointAst>,
    /// Explicit net name from `as "NAME"`. All endpoints of this
    /// statement (and every other statement naming the same string)
    /// merge into one named net.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_name: Option<String>,
    /// Netclass join from `class "NAME"` on the connect line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netclass: Option<String>,
    pub span: Span,
}

/// What an [`EndpointAst`] names.
///
/// `Pin` is the classic `U1.vout`. `Port` is a bare identifier naming a
/// module port (`-> vdd`); `Net` is a quoted net name (`-> "+3V3"`,
/// `-> "I2C0.sda"`), which is how a bus member is referenced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointRefKind {
    #[default]
    Pin,
    Port,
    Net,
}

impl EndpointRefKind {
    /// Serde helper: keep the field out of existing JSON when it is the
    /// classic `Pin` form, so pre-module snapshots are byte-identical.
    #[must_use]
    pub fn is_pin(&self) -> bool {
        matches!(self, Self::Pin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointAst {
    /// Component refdes (`Pin`), port name (`Port`), or net name
    /// (`Net`), depending on `ref_kind`.
    pub component: String,
    /// Pin name (`Pin`), the port name again (`Port`), or empty (`Net`).
    pub pin: String,
    #[serde(default, skip_serializing_if = "EndpointRefKind::is_pin")]
    pub ref_kind: EndpointRefKind,
    pub span: Span,
}

impl EndpointAst {
    /// A classic `component.pin` endpoint.
    #[must_use]
    pub fn pin(component: impl Into<String>, pin: impl Into<String>, span: Span) -> Self {
        Self {
            component: component.into(),
            pin: pin.into(),
            ref_kind: EndpointRefKind::Pin,
            span,
        }
    }

    /// A bare module-port reference (`-> vdd`).
    #[must_use]
    pub fn port(name: impl Into<String>, span: Span) -> Self {
        let name = name.into();
        Self {
            pin: name.clone(),
            component: name,
            ref_kind: EndpointRefKind::Port,
            span,
        }
    }

    /// A quoted net reference (`-> "I2C0.sda"`).
    #[must_use]
    pub fn net(name: impl Into<String>, span: Span) -> Self {
        Self {
            component: name.into(),
            pin: String::new(),
            ref_kind: EndpointRefKind::Net,
            span,
        }
    }
}

/// A reusable, parameterised block: `module "N" (port: type, …) { … }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleDeclStmt {
    pub name: String,
    pub ports: Vec<PortDeclAst>,
    pub params: Vec<ParamDeclAst>,
    pub statements: Vec<StatementAst>,
    pub span: Span,
}

/// One module/interface port: `vdd: power`, `i2c: I2C`, `alert: output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortDeclAst {
    pub name: String,
    /// Declared type: a direction keyword (`input`, `output`,
    /// `power`, `ground`, `bidirectional`) or an interface name. Quoted
    /// types can include a domain and width, e.g. `"power@VDD"` or
    /// `"input[8]"`.
    pub ty: String,
    pub span: Span,
}

/// One module parameter: `param r_pull: resistance = 4.7kohm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamDeclAst {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<ValueWithUnit>,
    /// `fixed`: the value is part of the reference the module copies.
    /// Overriding it at a `use` needs a `deviation "reason"`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    pub span: Span,
}

/// A recorded exception to a reference module: `deviation "reason"`, either
/// on one parameter override (`c_out = 47uF deviation "…"`) or on the whole
/// instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviationAst {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    pub reason: String,
    pub span: Span,
}

/// An interface bundle type: `interface "I2C" (sda: i2c_sda, scl: i2c_scl)`.
///
/// Declaring a bus (`bus "I2C0" (sda, scl)`) gives the bundle a concrete
/// set of nets; binding an interface to that bus in one clause connects
/// every member by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceDeclStmt {
    pub name: String,
    pub members: Vec<PortDeclAst>,
    pub span: Span,
}

/// A named group of nets: `bus "I2C0" (sda, scl)`.
///
/// Members are addressed as `<bus>.<member>` (for example `I2C0.sda`) and
/// exported to KiCad as a bus with a matching `bus_alias`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusDeclStmt {
    pub name: String,
    pub members: Vec<String>,
    pub span: Span,
}

/// One port binding inside a `use` block (`vdd -> "3V3"`) or one
/// member binding inside a `bind` block (`sda -> U9.gpio0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBindingAst {
    /// Port/member name, optionally qualified for an interface member
    /// (`i2c` or `i2c.sda`).
    pub port: String,
    /// Where the port goes. A `Net` target names a net (a bus name means
    /// "bind each member of the bundle to `<bus>.<member>`"); a `Pin`
    /// target wires the port straight to a component pin.
    pub target: EndpointAst,
    pub span: Span,
}

/// Instantiate a module: `use "Sensor" as CH1 (prefix "CH1_") { … }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UseStmt {
    pub module: String,
    /// Instance label; also the default refdes prefix and the emitted
    /// sheet name.
    pub label: String,
    /// Explicit refdes prefix; defaults to `<label>_`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Parameter overrides (`name = value`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<(String, ValueWithUnit)>,
    pub bindings: Vec<PortBindingAst>,
    /// Exceptions recorded against the module (`deviation "reason"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deviations: Vec<DeviationAst>,
    pub span: Span,
}

/// Connect a bus's members to endpoints in one clause:
/// `bind "I2C0" : I2C { sda -> U9.gpio0 }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindStmt {
    /// Bus being bound (must be declared).
    pub bus: String,
    /// Optional interface type name to check membership against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    pub connections: Vec<PortBindingAst>,
    pub span: Span,
}

/// A named net: `net "+3V3" { U1.vout, C3.p1, U2.vdd }`.
///
/// All listed endpoints merge into one net carrying `name`. The same
/// name may appear on several `net` blocks and `connect … as "NAME"`
/// lines — they all merge. An optional `class "PWR"` (either after
/// the name or as a line inside the body) joins the net to a
/// declared netclass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetDeclAst {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netclass: Option<String>,
    #[serde(default)]
    pub endpoints: Vec<EndpointAst>,
    pub span: Span,
}

/// A power rail with a declared voltage: `power "+3V3" 3.3v`.
///
/// A power declaration is a named net with a nominal voltage. It may
/// carry an optional endpoint body (`power "+3V3" 3.3v { U1.vout }`)
/// and an optional `class "PWR"` join, exactly like [`NetDeclAst`].
/// A bare declaration (no endpoints) still materializes the named
/// net so later `connect … as "+3V3"` lines join it and power-domain
/// inference sees the declared voltage instead of guessing from pin
/// names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerDeclAst {
    pub name: String,
    pub voltage: ValueWithUnit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netclass: Option<String>,
    #[serde(default)]
    pub endpoints: Vec<EndpointAst>,
    pub span: Span,
}

/// A declared ground domain (absmach/synth#464):
///
/// ```text
/// ground_domain AGND {
///   join R_GND
///   crossing ADC_SCLK stitch C20
///   crossing ADC_DOUT stitch join
/// }
/// ```
///
/// The domain is its ground net. `join` names the one part (a net tie or a
/// 0 Ω link) that bridges it to another ground. Each `crossing` names a
/// signal that runs between this domain and another, and how its return
/// current crosses: over the `join`, or through a stitching part (a
/// capacitor between the two grounds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundDomainStmt {
    pub net: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crossings: Vec<GroundCrossingAst>,
    pub span: Span,
}

/// A copper fill on one net. Its region is given one of two ways.
///
/// Round the parts it joins:
///
/// ```synth
/// pour "SHUNT_V" {
///   around Q_VL, R_SH_V
///   layers "F.Cu"
///   margin 0.4mm
/// }
/// ```
///
/// The fill covers the bounding box of the named parts' pads on that net,
/// grown by `margin`, on each listed copper layer. It gives a high-current
/// path a width the router cannot neck down: the router draws tracks, and the
/// fill is poured after it, solid-connected to every pad of the net inside it.
///
/// Or as an explicit polygon in board coordinates:
///
/// ```synth
/// pour "P1V2" {
///   polygon (12.5mm, 30mm) (80mm, 30mm) (80mm, 64mm) (12.5mm, 64mm)
///   layers "In5.Cu"
/// }
/// ```
///
/// This is how a copper layer is split between supplies. Exactly one of
/// `around` and `polygon` is given; the parser refuses a pour with neither
/// or with both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PourStmt {
    pub net: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub around: Vec<String>,
    /// The region's vertices in order, as `(x, y)` board coordinates. Empty
    /// for an `around` pour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub polygon: Vec<(ValueWithUnit, ValueWithUnit)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<ValueWithUnit>,
    pub span: Span,
}

/// `crossing <net> stitch <join | refdes>` inside a `ground_domain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundCrossingAst {
    pub net: String,
    /// `join`, or the reference designator of the stitching part.
    pub stitch: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPairStmt {
    pub pos: String,
    pub neg: String,
    pub attrs: Vec<DiffPairAttr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum DiffPairAttr {
    /// Characteristic differential impedance, e.g. `90ohm`.
    Impedance(ValueWithUnit),
    /// Length the two halves may differ by, e.g. `0.15mm`.
    MaxSkew(ValueWithUnit),
    /// How hard the router should work to couple and match the halves.
    Couple { mode: String, span: Span },
}

/// A named routing-constraint class: `netclass "PWR" { trace_width 0.5mm clearance 0.2mm }`.
///
/// Nets join the class with `class "PWR"` on a `net`, `power`, or
/// `connect` statement, and the PCB exporter emits one KiCad
/// `net_class` per declared class carrying its member nets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetclassStmt {
    pub name: String,
    pub attrs: Vec<NetclassAttr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum NetclassAttr {
    TraceWidth(ValueWithUnit),
    Clearance(ValueWithUnit),
    /// Explicit hue for the class (`color "#c2410c"`), applied to the
    /// schematic `net_settings` colour. Six-digit `#rrggbb` (the
    /// leading `#` optional).
    Color(String),
    /// Single-ended characteristic impedance target for the class's nets
    /// (`impedance 50ohm`). Distinct from a `diff_pair`'s differential
    /// impedance: this sizes one trace against its reference plane.
    Impedance(ValueWithUnit),
    /// Current the class's nets carry (`current 1.5A`), used to check routed
    /// width against the IPC-2221 ampacity curve.
    Current(ValueWithUnit),
    /// Finished diameter of a via on this class's nets
    /// (`via_diameter 0.6mm`), and the hole drilled through it
    /// (`via_drill 0.3mm`). The pair is the escape geometry a
    /// fine-pitch package needs to state: the exporter wrote one
    /// constant for every class on every board before this existed.
    ViaDiameter(ValueWithUnit),
    ViaDrill(ValueWithUnit),
    /// Give the class's nets a copper plane (`plane`): a full-board zone on
    /// each plane layer, so a rail has a low-impedance path instead of only
    /// routed traces. Opt-in, because on a two-layer board a plane competes
    /// with signal routing.
    Plane,
    /// The same, on the named copper layers and no other
    /// (`plane "In1.Cu"`), KiCad names. On a ground net this replaces the
    /// exporter's own choice of layers.
    PlaneOn {
        layers: Vec<String>,
    },
    /// Maximum routed length for the class's nets (`max_length 50mm`), a
    /// length-match/ propagation-delay budget.
    MaxLength(ValueWithUnit),
    /// Length the class's nets may differ from each other (`max_skew 1mm`), a
    /// bus/group length-match budget.
    MaxSkew(ValueWithUnit),
    /// How fast the class's nets switch (`edge_rate slow`, `medium` or `fast`).
    /// A slow net is not given a ground return via and its layer change is only a warning; an
    /// undeclared net is treated as fast, because a generic output or
    /// bidirectional pin carries a fast SPI, USB or timer edge too.
    EdgeRate {
        rate: String,
        span: Span,
    },
    /// Copper layers the class's nets may be routed on
    /// (`layers "F.Cu", "B.Cu"`), KiCad names. Pins a controlled-impedance
    /// pair to the outer layer its impedance was derived for. A struct
    /// variant, since the enum is internally tagged and a tagged newtype
    /// cannot hold a list.
    Layers {
        layers: Vec<String>,
    },
    /// Working voltage of the class's nets (`voltage 12v`), overriding the
    /// rail voltage power-domain inference finds. Voltage-aware clearance
    /// (`E-SYNTH-DRC-025`) reads it.
    Voltage(ValueWithUnit),
    /// Whether the class's nets sit behind a fuse or eFuse: `protected` or
    /// `unprotected`. An input-connector rail is unprotected by default and
    /// gets the profile's extra clearance margin.
    Protection {
        protected: bool,
    },
    /// Length every net of the class is tuned to (`target_length 42mm`).
    /// Without one the router tunes to the longest member or the reference.
    TargetLength(ValueWithUnit),
    /// The net the class is matched to (`reference "DQS_P"`), such as a byte
    /// lane's strobe: the others are tuned to its length.
    Reference(String),
}

/// `no_connect U1.L9, U1.J10`: pins that are intentionally unused. The
/// exporter already draws a cross on every unreached pin; this statement is
/// how the design says the cross is intended rather than an omission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoConnectStmt {
    pub pins: Vec<EndpointAst>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepoutStmt {
    pub name: String,
    pub attrs: Vec<KeepoutAttr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum KeepoutAttr {
    Radius(ValueWithUnit),
    /// A component whose placed centre anchors the keepout.
    Anchor {
        component: String,
        span: Span,
    },
    /// An explicit board coordinate.
    At {
        x: ValueWithUnit,
        y: ValueWithUnit,
    },
    /// Copper layers the rule area covers; empty means every copper layer.
    Layers(Vec<String>),
    /// Nets whose copper the keepout must let through (`allow "A", "B"`).
    Allow {
        nets: Vec<String>,
        span: Span,
    },
}

/// A numeric literal paired with an engineering unit, e.g. `90ohm`, `20mm`.
///
/// Stored as a serialized decimal string plus a unit token to preserve the
/// user's exact written form (no float rounding). Phase 2 will convert
/// these to integer base units (nanometers, microvolts, ...) inside the IR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueWithUnit {
    pub literal: String,
    pub unit: Unit,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Unit {
    // Length
    Mm,
    Mil,
    // Resistance
    Ohm,
    Kohm,
    Mohm,
    // Voltage
    V,
    Mv,
    // Current
    A,
    Ma,
    // Frequency
    Mhz,
    Ghz,
    // Capacitance
    Pf,
    Nf,
    Uf,
    // Temperature
    /// Degrees Celsius (`70C`, `-20C`).
    C,
}

/// Returned by `<Unit as FromStr>::from_str` when a unit token is
/// not recognized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownUnit;

impl std::fmt::Display for UnknownUnit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unknown engineering unit")
    }
}

impl std::error::Error for UnknownUnit {}

impl std::str::FromStr for Unit {
    type Err = UnknownUnit;

    /// Parse the canonical lowercase spelling. The lexer reports unknown
    /// units as `E-SYNTH-PARSE-023`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "mm" => Unit::Mm,
            "mil" => Unit::Mil,
            "ohm" => Unit::Ohm,
            "kohm" => Unit::Kohm,
            "mohm" => Unit::Mohm,
            "v" => Unit::V,
            "mv" => Unit::Mv,
            "a" => Unit::A,
            "ma" => Unit::Ma,
            "mhz" => Unit::Mhz,
            "ghz" => Unit::Ghz,
            "pf" => Unit::Pf,
            "nf" => Unit::Nf,
            "uf" => Unit::Uf,
            "c" => Unit::C,
            _ => return Err(UnknownUnit),
        })
    }
}

impl Unit {
    pub fn as_str(self) -> &'static str {
        match self {
            Unit::Mm => "mm",
            Unit::Mil => "mil",
            Unit::Ohm => "ohm",
            Unit::Kohm => "kohm",
            Unit::Mohm => "mohm",
            Unit::V => "v",
            Unit::Mv => "mv",
            Unit::A => "a",
            Unit::Ma => "ma",
            Unit::Mhz => "mhz",
            Unit::Ghz => "ghz",
            Unit::Pf => "pf",
            Unit::Nf => "nf",
            Unit::Uf => "uf",
            Unit::C => "c",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_round_trip() {
        use std::str::FromStr as _;
        for u in [
            Unit::Mm,
            Unit::Mil,
            Unit::Ohm,
            Unit::Kohm,
            Unit::V,
            Unit::Mv,
            Unit::A,
            Unit::Ma,
            Unit::Mhz,
            Unit::Ghz,
            Unit::Pf,
            Unit::Nf,
            Unit::Uf,
            Unit::C,
        ] {
            assert_eq!(Unit::from_str(u.as_str()).unwrap(), u);
        }
        assert!(Unit::from_str("parsec").is_err());
    }

    #[test]
    fn ast_json_round_trip() {
        let ast = ProgramAst {
            imports: vec![ImportAst {
                path: "stdlib.synth".into(),
                span: Span::new(0, 21),
            }],
            board: BoardAst {
                name: "hello".into(),
                statements: vec![StatementAst::Layers(LayersStmt {
                    count: 4,
                    span: Span::new(40, 48),
                })],
                span: Span::new(22, 60),
            },
            span: Span::new(0, 60),
        };
        let json = serde_json::to_string(&ast).unwrap();
        let back: ProgramAst = serde_json::from_str(&json).unwrap();
        assert_eq!(ast, back);
    }

    #[test]
    fn statement_tagged_on_stmt_to_avoid_kind_collision() {
        let s = StatementAst::Layers(LayersStmt {
            count: 4,
            span: Span::new(0, 0),
        });
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["stmt"], "layers");
        assert_eq!(v["count"], 4);

        // Critical: this case must not corrupt the kind field of a
        // component, which is itself called "kind" in the struct.
        let c = StatementAst::Component(ComponentDeclAst {
            refdes: "U1".into(),
            kind: "mcu".into(),
            part: Some("rp2350".into()),
            value: Some("10k".into()),
            dnp: false,
            properties: BTreeMap::new(),
            placement_hint: None,
            escape: None,
            span: Span::new(0, 0),
        });
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["stmt"], "component");
        assert_eq!(v["kind"], "mcu");
        assert_eq!(v["refdes"], "U1");
    }
}
