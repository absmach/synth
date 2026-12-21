// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::capability::{ElectricalType, PinCapability};

/// Stable identifier for a registry part. Lowercase, no spaces, matches
/// the filename: `rp2350.synth.toml` → `PartId("rp2350")`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PartId(pub String);

impl PartId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for PartId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Physical pin number (string, not int, because real-world parts have
/// pin numbers like `A1`, `B7`, `EP` for exposed pads).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PinNumber(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    #[default]
    Active,
    Nrnd,
    Obsolete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub id: PartId,
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,

    #[serde(default)]
    pub version: u32,

    #[serde(default)]
    pub lifecycle: Lifecycle,

    #[serde(default)]
    pub signed_by: Vec<String>,

    #[serde(default)]
    pub substitutes: Vec<PartId>,

    /// Manufacturer Part Number (e.g. `"RP2350A"`).
    #[serde(default)]
    pub mpn: Option<String>,

    /// LCSC part number for JLCPCB assembly ordering (e.g. `"C2040"`).
    #[serde(default, alias = "lcsc_id")]
    pub lcsc_pn: Option<String>,

    #[serde(default)]
    pub pins: Vec<Pin>,

    #[serde(default)]
    pub required_decoupling: Vec<RequiredDecoupling>,

    /// Reference to a KiCad stock symbol library entry, e.g.
    /// `"Device:R"`, `"Regulator_Linear:AMS1117-3.3"`. When present,
    /// the KiCad exporter emits this as the `(lib_id ...)` value on
    /// instances and **does not** synthesize a rectangle body —
    /// KiCad's bundled global library resolves the reference.
    /// When `None`, the exporter falls back to a synthesized
    /// rectangle so long-tail parts still open in KiCad.
    #[serde(default)]
    pub kicad_symbol: Option<String>,

    /// Reference to a KiCad stock footprint library entry, e.g.
    /// `"Resistor_SMD:R_0603_1608Metric"`. Used by the PCB exporter
    /// (Phase 7+) and embedded in the schematic's `Footprint`
    /// property so KiCad's 3D viewer can resolve the matching
    /// `.step` model.
    #[serde(default)]
    pub kicad_footprint: Option<String>,

    /// Physical footprint dimensions for fast spatial layout / continuous placement without parsing KiCad geometry.
    #[serde(default)]
    pub footprint_dimensions: Option<FootprintDimensions>,

    /// Electrical operating conditions and power limits.
    #[serde(default)]
    pub operating_conditions: Option<OperatingConditions>,

    /// Vendor or hand-written SPICE subcircuit attached to this part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spice: Option<SpiceModel>,

    /// Curation/trust metadata (Phase 15, R15.3). Absent for legacy
    /// seed parts — treated as `source = "seed"` for back-compat, which
    /// is considered verified (proof-read by the core team). Generated,
    /// imported, or authored parts (Tier 2) normally carry an empty
    /// `reviewed_by`, which triggers `W-SYNTH-PART-UNVERIFIED` at
    /// export unless `--allow-unverified-parts` is passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
}

/// Trust/curation metadata for a registry part (Phase 15, R15.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Provenance {
    /// How the part entered the registry.
    /// `seed` = shipped by core (verified); `generated` = via
    /// `synth part import lcsc`; `imported` = via `synth part import
    /// kicad`; `authored` = via `synth_author_part`.
    #[serde(default)]
    pub source: ProvenanceSource,

    /// Tool/version that produced the entry, e.g.
    /// `"synth-part-import-lcsc 0.1"`.
    #[serde(default)]
    pub generator: Option<String>,

    /// Datasheet URL; also populates the exported symbol `Datasheet`
    /// property (`symbol_lib.rs`).
    #[serde(default)]
    pub datasheet_url: Option<String>,

    /// Revision or issue of the source used to derive this registry entry.
    #[serde(default, alias = "revision", skip_serializing_if = "Option::is_none")]
    pub datasheet_revision: Option<String>,

    /// Declared license identifier or SPDX license expression for the
    /// source material. This records source terms and does not grant rights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,

    /// Manufacturer named by the exact orderable identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,

    /// Manufacturer package or mating format associated with the evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,

    /// Explicit platform roles and interface capabilities. Generic keyword
    /// matches never imply platform compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<crate::platform::PlatformPart>,

    /// Other primary sources used to establish distinct facts such as
    /// connector ratings or footprint geometry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ProvenanceReference>,

    /// Reviewer identity. Empty ⇒ unverified (emits
    /// `W-SYNTH-PART-UNVERIFIED` at export).
    #[serde(default)]
    pub reviewed_by: Option<String>,

    /// ISO-8601 review date.
    #[serde(default)]
    pub reviewed_at: Option<String>,

    /// Upstream LCSC part number when the part came from EasyEDA/LCSC.
    #[serde(default)]
    pub upstream_lcsc_pn: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceReference {
    pub purpose: String,
    pub url: String,
    pub revision: String,
    /// A declared source license or SPDX `NOASSERTION` when the source does
    /// not state its terms.
    pub license: String,
}

/// Origin of a registry part (Phase 15, R15.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceSource {
    /// Shipped by the core team; proof-read and (for Tier 1) signed.
    #[default]
    Seed,
    /// Produced by `synth part import lcsc`.
    Generated,
    /// Produced by `synth part import kicad`.
    Imported,
    /// Produced by `synth_author_part` (datasheet-driven).
    Authored,
}

/// A SPICE subcircuit attached to a registry part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpiceModel {
    /// Model file path, relative to a registry directory.
    pub file: String,
    /// Subcircuit name, without the leading `.subckt`.
    pub subckt: String,
    /// Pin names in subcircuit terminal order.
    pub pin_order: Vec<String>,
    /// Subcircuit parameters written on the `X` line.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// Vendor dialect `ngbehavior` mode; all parts in a run must agree.
    #[serde(default)]
    pub dialect: Option<SpiceDialect>,
}

/// The vendor dialect a model file was written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpiceDialect {
    Ps,
    Lt,
    Ltps,
}

impl SpiceDialect {
    /// The `ngbehavior` value and the TOML spelling.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ps => "ps",
            Self::Lt => "lt",
            Self::Ltps => "ltps",
        }
    }
}

impl Part {
    /// A part is unverified unless its provenance names a reviewer. An
    /// absent `[provenance]` section is the most unverified state of all:
    /// nothing records who checked the part against its datasheet.
    pub fn is_unverified(&self) -> bool {
        match &self.provenance {
            None => true,
            Some(p) => p.reviewed_by.as_deref().unwrap_or("").trim().is_empty(),
        }
    }
}

#[allow(clippy::struct_field_names)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootprintDimensions {
    pub width_mm: f64,
    pub height_mm: f64,
    /// Centre of the physical footprint envelope relative to KiCad's origin.
    /// This is the courtyard centre when present, otherwise the pad-bounds
    /// centre. Most footprints are centred at the origin; imported connectors
    /// and slots often put their origin at an end of the pad row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_offset_x_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_offset_y_mm: Option<f64>,
    #[serde(default)]
    pub courtyard_margin_mm: Option<f64>,
    /// Direction the connector's mating opening faces in the footprint's
    /// unrotated KiCad coordinate frame. This is intentionally separate from
    /// the footprint bbox: a bbox cannot tell an agent whether a connector is
    /// physically accessible from an edge.
    #[serde(default)]
    pub mating_face: Option<MatingFace>,
    /// Signed distance from the footprint origin to the connector's mating
    /// plane, along [`Self::mating_face`]'s outward direction, in mm. The
    /// mating plane is the face a cable or plug must reach; for a mid-mount
    /// USB-C it is the shell front, not the courtyard edge. With it the
    /// depth check (`E-SYNTH-DRC-024`) and edge docking place the plane, not
    /// the courtyard, on the board edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mating_plane_offset_mm: Option<f64>,
    /// Allowed `[min, max]` overhang of the mating plane past the board
    /// edge, in mm: `0` is flush, positive hangs past the edge, negative is
    /// recessed. Defaults to `[0, 0]` (flush) when only the offset is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mating_overhang_mm: Option<[f64; 2]>,
    /// The overhang the manufacturer's drawing asks for, in mm, inside
    /// [`Self::mating_overhang_mm`]. Placement docks the part anywhere in the
    /// range; the export then slides it here once the board edge is final.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mating_seat_mm: Option<f64>,
    /// The part is reached from outside the product: a cable, a card or a
    /// plug goes into it through the enclosure (USB, RJ45, HDMI, microSD).
    /// It must sit on a board edge with [`Self::mating_face`] pointing out
    /// of it (`E-SYNTH-DRC-031`). A connector a cable reaches inside the
    /// enclosure (a battery JST, a flat-flex socket, a board-to-board
    /// header) leaves this unset: it may sit anywhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edge_mount: bool,
    /// Direction the part's antenna end faces in the footprint's unrotated
    /// KiCad frame, for a module with a printed or chip antenna. That end
    /// must reach the board edge it faces, so the ground plane and the rest
    /// of the board stay out of the antenna's near field
    /// (`E-SYNTH-DRC-032`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antenna_face: Option<MatingFace>,
    /// Distance from the footprint origin to the antenna end of the module
    /// body, along [`Self::antenna_face`], in mm: the body outline on
    /// `F.Fab`, not the courtyard, which for a module includes the antenna
    /// keep-out and can be twice the body's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antenna_plane_offset_mm: Option<f64>,
    /// Side of the part the reference label prefers on the silkscreen, in
    /// board axes after placement. Tried before the default offset; the
    /// exporter still moves the label if that side is blocked.
    #[serde(default)]
    pub label_side: Option<LabelSide>,
    /// Leave the reference label off the silkscreen. A design can override
    /// this per part in its placement sidecar.
    #[serde(default)]
    pub label_hidden: Option<bool>,
    /// The footprint's KiCad type, as its library file's `(attr ...)` gives
    /// it. Read only when that file is not installed and the exporter
    /// synthesizes a body: the footprint name alone cannot always say, since
    /// KiCad's `Connector_JST` library holds through-hole and SMD parts with
    /// no `THT` in either name. Leave it out to fall back to the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<FootprintMount>,
}

/// A KiCad footprint type, the first token of the footprint's `(attr ...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FootprintMount {
    /// `(attr smd)`.
    Smd,
    /// `(attr through_hole)`.
    ThroughHole,
    /// No type in the `(attr ...)`, as on KiCad's mounting holes and test
    /// pads, which carry only `exclude_from_pos_files` and similar flags.
    Unspecified,
}

impl FootprintMount {
    /// The KiCad `(attr ...)` token, or `None` for [`Self::Unspecified`].
    pub fn kicad_attr(self) -> Option<&'static str> {
        match self {
            Self::Smd => Some("smd"),
            Self::ThroughHole => Some("through_hole"),
            Self::Unspecified => None,
        }
    }
}

/// A side of a part, in board axes, for its silkscreen label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelSide {
    Above,
    Below,
    Left,
    Right,
}

/// Cardinal direction of a connector's mating opening before placement
/// rotation. Coordinates use the same screen convention as KiCad footprints:
/// `Top` is negative Y and `Bottom` is positive Y.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatingFace {
    Top,
    Right,
    Bottom,
    Left,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OperatingConditions {
    #[serde(default)]
    pub min_voltage_v: Option<f64>,
    #[serde(default)]
    pub max_voltage_v: Option<f64>,
    #[serde(default)]
    pub max_current_ma: Option<f64>,

    /// Whether [`Self::max_current_ma`] is a budget for a rail this part
    /// supplies, rather than a consumption limit. `None` (the default)
    /// means "decide from the pin map": a part with a `power_output` pin
    /// is treated as supplying a rail. `Some(false)` explicitly opts out,
    /// e.g. an internal LDO decoupling tap. `Some(true)` forces it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_budget: Option<bool>,
    /// Forward voltage at [`Self::forward_current_ma`], in volts. A
    /// diode or LED with both fields gets a built-in SPICE model;
    /// without them it needs a registry `[spice]` model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward_voltage_v: Option<f64>,
    /// Forward current at which [`Self::forward_voltage_v`] is quoted,
    /// in milliamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward_current_ma: Option<f64>,
    /// Worst-case power the part dissipates, in milliwatts. With
    /// [`Self::thermal_resistance_c_per_w`] this drives the thermal check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_power_mw: Option<f64>,
    /// Junction-to-ambient thermal resistance, in degrees C per watt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal_resistance_c_per_w: Option<f64>,
    /// The datasheet's operating ambient temperature range, in degrees C
    /// (e.g. `-40.0` and `85.0`). A board's `ambient` requirement is held to
    /// it (ADR 0003); a part without it leaves that requirement unverified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient_min_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient_max_c: Option<f64>,
    /// Reverse breakdown (zener) voltage in volts, where the voltage is the
    /// part's function: nominal, and the datasheet's minimum and maximum,
    /// all at [`Self::breakdown_test_current_ma`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown_voltage_v: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown_voltage_min_v: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown_voltage_max_v: Option<f64>,
    /// The current the breakdown voltage is specified at, in milliamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown_test_current_ma: Option<f64>,
    /// Feedback reference voltage of an adjustable regulator, in volts:
    /// the datasheet's minimum and maximum at the test conditions. A
    /// resistor divider from the output to the `feedback` pin sets
    /// `Vout = Vref * (1 + Rtop / Rbottom)`, so this range is what the
    /// worst-case divider check (`E-SYNTH-POWER-013`) multiplies by. Both
    /// must be present for the check to run; neither is ever assumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback_vref_min_v: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback_vref_max_v: Option<f64>,
    /// Largest current into or out of the feedback pin, in amps (the
    /// datasheet's `IFB` maximum). It flows through the top divider resistor
    /// and shifts the output by up to `IFB * Rtop` either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback_leakage_max_a: Option<f64>,
    /// How far a resistor's, capacitor's or inductor's value may be from
    /// its marked value, in percent either way, as the datasheet or the
    /// tolerance letter of the part number states it: 10 for a `K`
    /// capacitor. Left out of a generic part, whose tolerance depends on
    /// what is bought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_tolerance_pct: Option<f64>,
    /// Output change over the load range, as a percent of the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_regulation_pct: Option<f64>,
    /// Output change over the input range, as a percent of the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_regulation_pct: Option<f64>,
    /// EN pin voltage at which the regulator starts switching, in volts: the
    /// datasheet's minimum, typical and maximum rising threshold. A testbench
    /// divider midpoint at the intended turn-on input is checked against the
    /// minimum and maximum so the limit is the device's, not a guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_rising_v_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_rising_v_typ: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_rising_v_max: Option<f64>,
    /// EN pin voltage at which the regulator stops switching, in volts, for
    /// a datasheet that states an absolute falling threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_falling_v_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_falling_v_typ: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_falling_v_max: Option<f64>,
    /// Hysteresis below the rising threshold, in volts, for a datasheet that
    /// states hysteresis instead of an absolute falling threshold. The
    /// falling threshold is then `enable_rising_v_* - enable_hysteresis_v_typ`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_hysteresis_v_typ: Option<f64>,
    /// Power-good low-level output voltage, in volts: the datasheet's
    /// maximum at [`Self::pg_test_current_ma`]. A pull-up resistor must keep
    /// the released level high and still let the flag pull below the next
    /// regulator's EN-low threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pg_vol_max_v: Option<f64>,
    /// Sink current the power-good low level is specified at, in milliamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pg_test_current_ma: Option<f64>,
    /// Power-good on-resistance, in ohms, for a datasheet that specifies the
    /// flag as a resistance instead of a low-level voltage. The low level at
    /// a sink current `I` is then `I * pg_rds_on_typ_ohm`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pg_rds_on_typ_ohm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    /// Logical pin name as used in SynthSpec endpoints (`U1.spi0`).
    pub name: String,

    /// Physical pin number as printed in the datasheet.
    pub number: PinNumber,

    pub electrical_type: ElectricalType,

    #[serde(default)]
    pub capabilities: Vec<PinCapability>,

    /// `true` if a connection to this pin is required for the part to
    /// function. Floating required pins emit `E-SYNTH-CONNECT-001`.
    #[serde(default)]
    pub required: bool,

    /// `true` for a copper pad the footprint has and the symbol does not:
    /// an exposed thermal pad, a mounting lug, a shield tab.
    ///
    /// Such a pad is real copper and must be declared, or it is copper under
    /// the package that no pin map accounts for -- `E-SYNTH-QUAL-002`. But it
    /// has no symbol pin to agree with, so the usual rule that every declared
    /// number exists on the symbol cannot apply to it. Both checks skip these
    /// pins; the pad checks do not.
    ///
    /// `tmp117_temperature` is why this exists: its package is a WSON-6 whose
    /// pad 7 is the thermal pad, and the stock `TMP117xxDRV` symbol extends
    /// `TMP102xxDRL`, which stops at pin 6. Before this the part could name
    /// the right footprint or declare every pad, but not both.
    ///
    /// Not serialised when false, so adding it moved no IR snapshot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub footprint_only: bool,

    /// A pull the part holds this pin with inside, by its datasheet, so it
    /// may be left open: an unconnected input or reset pin with one sits at
    /// a defined level. Only for a datasheet that says so.
    ///
    /// Not serialised when absent, so adding it moved no IR snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_pull: Option<InternalPull>,

    /// Another pin of this part that this one must share a net with, by the
    /// datasheet: an exposed pad that is ground (`"gnd"`), or a second supply
    /// pad of one rail (a modem's VBAT_RF beside its VBAT_BB). A floating
    /// required pin with one gets a fix that wires it to that pin.
    ///
    /// Not serialised when absent, so adding it moved no IR snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joins: Option<String>,

    /// Unit or gate identifier for multi-unit components (e.g. `"A"`, `"B"` for dual op-amps).
    #[serde(default)]
    pub unit: Option<String>,

    /// Maximum safe voltage input/output for this pin (e.g., `5.0` for 5V tolerant pins).
    #[serde(default)]
    pub voltage_max_v: Option<f64>,

    /// Minimum voltage for this pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage_min_v: Option<f64>,

    /// Nominal operating voltage for this pin (e.g., `3.3` or `5.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage_nominal_v: Option<f64>,

    /// Datasheet output-drive levels and current limits, for an output pin
    /// the simulation may drive as a DC source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<PinDrive>,

    /// Datasheet PWM capability of an output pin, for a transient pulse
    /// source in `synth sim`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwm: Option<PinPwm>,

    /// Datasheet gate data for a transistor's control pin: the input
    /// capacitance that sets the gate edge the simulation measures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<PinGate>,
}

/// Datasheet gate data for a transistor control pin. Every field is required
/// whenever the block is present.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinGate {
    /// Small-signal input capacitance at the datasheet conditions
    /// (`Ciss` for a MOSFET), in picofarads.
    pub input_capacitance_pf: f64,
    /// Datasheet page or table the value came from.
    pub datasheet_ref: String,
}

/// The direction of a pin's internal pull.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InternalPull {
    Up,
    Down,
}

/// Datasheet output-drive data for an IC pin. Every numeric field is required;
/// `datasheet_ref` is required whenever the block is present.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinDrive {
    /// High output level at no load, in volts.
    pub high_v: f64,
    /// Low output level at no load, in volts.
    pub low_v: f64,
    /// Maximum current the pin may source, in milliamps.
    pub max_source_ma: f64,
    /// Maximum current the pin may sink, in milliamps.
    pub max_sink_ma: f64,
    /// Series output resistance, in ohms. Absent means an ideal source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_resistance_ohm: Option<f64>,
    /// Datasheet page or table the values came from.
    #[serde(default)]
    pub datasheet_ref: Option<String>,
}

/// Datasheet PWM data for an IC output pin. `synth sim` uses it to decide
/// that a pin's testbench source is a pulse and to pick a period the design
/// can actually generate; every field is required whenever the block is
/// present, like `[pins.drive]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinPwm {
    /// Maximum PWM frequency the pin can toggle at, in hertz.
    pub pwm_max_hz: f64,
    /// Datasheet page or table the value came from.
    pub datasheet_ref: String,
}

impl Pin {
    pub fn nominal_voltage_v(&self) -> Option<f64> {
        self.voltage_nominal_v.or(self.voltage_max_v)
    }
}

/// A decoupling requirement attached to a power pin or power rail.
///
/// Phase 3 records the requirement structurally but does not yet
/// enforce it (decoupling checks are a Phase 3.5 rule); the field
/// exists so that authored parts can carry the data forward.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequiredDecoupling {
    pub net: String,
    pub value: String,
    pub count: u32,
    #[serde(default)]
    pub max_distance_mm: Option<f64>,
    /// The pin whose net the capacitors' other terminal joins, for a
    /// capacitor that does not go to ground: a buck's bootstrap capacitor
    /// runs from `bs` to `sw`. `None` means the usual decoupling capacitor
    /// on the net named by `net`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The kind of two-pin part between the pin named by `net` and the net
    /// the capacitors sit on: a buck's output capacitor is on the far side of
    /// the inductor from `sw`, so `net = "sw"`, `through = "inductor"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    /// Only apply this rule when the part's supply rail is above this
    /// voltage. A bridge whose V3 pin is an internal regulator tap needs the
    /// V3 capacitor at 5 V but ties V3 to a 3.3 V supply directly; one rule
    /// cannot say both without this condition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_supply_over_v: Option<f64>,
}

impl Part {
    /// Whether this part supplies a rail other components may draw from, so
    /// that `max_current_ma` is a budget to spend rather than a draw to count.
    /// An explicit `power_budget` wins; otherwise a `power_output` pin decides.
    #[must_use]
    pub fn supplies_a_rail(&self) -> bool {
        let Some(oc) = self.operating_conditions.as_ref() else {
            return false;
        };
        if oc.max_current_ma.is_none() {
            return false;
        }
        match oc.power_budget {
            Some(budget) => budget,
            None => self
                .pins
                .iter()
                .any(|p| p.electrical_type == ElectricalType::PowerOutput),
        }
    }

    pub fn find_pin(&self, name: &str) -> Option<&Pin> {
        self.pins.iter().find(|p| p.name == name)
    }

    pub fn is_level_shifter(&self) -> bool {
        let k = self.kind.to_lowercase();
        k == "level_shifter"
            || k == "translator"
            || k == "isolator"
            || k == "optocoupler"
            || k == "buffer"
            || k == "transceiver"
    }
}
