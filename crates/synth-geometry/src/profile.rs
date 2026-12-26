// SPDX-License-Identifier: Apache-2.0

//! Manufacturer DRC profile — per-fab rule constants.
//!
//! Profiles live as TOML files under `profiles/<name>.toml`
//! (slice 2 ships the JLC/PCBWay/OSHPark catalog). For slice
//! 1A we ship a single hard-coded default + the loader so the
//! `synth drc` CLI works without a profile file argument.
//!
//! All rule values are in millimetres at the TOML boundary;
//! the IR converts to nanometers on load.

use crate::mm_to_nm;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A complete manufacturer DRC profile. Slice 1A carried the
/// three trace / clearance rule values; slice 1B adds the
/// drill / annular / drill-to-copper trio so the via-aware
/// rules have constants to compare against. Mask sliver and
/// silk overlap (slice 1C) will add two more fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManufacturerProfile {
    /// Display name. Embedded in `DrcReport` so downstream
    /// consumers can verify which profile produced a report.
    pub name: String,
    /// Minimum copper trace width, in nanometers.
    pub min_trace_width_nm: i64,
    /// Minimum copper-to-copper clearance between distinct
    /// nets, in nanometers.
    pub min_copper_clearance_nm: i64,
    /// The narrowest track Synth draws of its own accord, in nanometers: the
    /// companion of [`Self::default_clearance_nm`]. 0 where the profile
    /// gives no figure; read it through [`Self::routing_trace_width_nm`].
    #[serde(default)]
    pub default_trace_width_nm: i64,
    /// The clearance copper is routed at where the design states none, in
    /// nanometers. A fabricator's minimum is what it can build, not what a
    /// board should be drawn at everywhere: its page says of its own minimum
    /// to "stay well above if possible". 0 where the profile gives no
    /// figure; read it through [`Self::routing_clearance_nm`].
    #[serde(default)]
    pub default_clearance_nm: i64,
    /// Minimum distance from any copper to the Edge.Cuts
    /// board outline, in nanometers.
    pub min_copper_to_edge_nm: i64,
    /// Minimum drilled hole diameter (vias + through-hole pad
    /// drills), in nanometers. JLC's standard tier is 0.2 mm;
    /// going below that incurs the "min hole size 0.2 mm"
    /// surcharge.
    pub min_drill_diameter_nm: i64,
    /// Minimum annular ring width of a via: copper pad radius minus drill
    /// radius. The ring around the plated hole of a part's lead is a limit
    /// of its own, [`Self::min_pth_annular_ring_nm`].
    pub min_annular_ring_nm: i64,
    /// Minimum annular ring around the plated hole a part's lead is soldered
    /// into, in nanometers. A fabricator asks more copper here than round a
    /// via. 0 where the profile gives no figure of its own; read it through
    /// [`Self::pth_annular_ring_nm`].
    #[serde(default)]
    pub min_pth_annular_ring_nm: i64,
    /// Smallest via the design allows, in nanometers. 0 where only the drill
    /// and its ring count. Read it through [`Self::min_via_diameter_nm`].
    #[serde(default)]
    pub design_via_diameter_nm: i64,
    /// Minimum clearance from any drilled hole's edge to copper
    /// belonging to a different net, in nanometers.
    pub min_drill_to_copper_nm: i64,
    /// For the DFM floors below, 0 (also what a TOML profile that omits them
    /// reads) means the profile has no published figure and the rule is not run.
    ///
    /// Minimum gap between a silkscreen stroke's edge and a pad on the
    /// same side, in nanometers. JLCPCB's published figure is 0.15 mm.
    #[serde(default)]
    pub min_silk_to_pad_nm: i64,
    /// Minimum gap between a silkscreen stroke's edge and a drilled hole,
    /// on either side of the board, in nanometers. JLCPCB does not publish
    /// this figure; 0.15 mm is assumed, to be calibrated against its DFM tool.
    #[serde(default)]
    pub min_silk_to_hole_nm: i64,
    /// Minimum silkscreen stroke width, in nanometers. JLCPCB's published
    /// figure is 0.15 mm; its DFM tool grades thinner silk a Warning.
    #[serde(default)]
    pub min_silk_width_nm: i64,
    /// Minimum copper gap between pads (and vias) on the same side, in
    /// nanometers, whatever their nets. JLCPCB's published figure is 0.15 mm.
    #[serde(default)]
    pub min_pad_to_pad_nm: i64,
    /// Pad spacing below this is a Danger; from here up to `min_pad_to_pad_nm`
    /// it is a Warning. JLCDFM's scale is 0.10 mm and 0.15 mm.
    #[serde(default)]
    pub pad_to_pad_danger_nm: i64,
    /// Copper of one net with a gap under this (`gap < value`) is treated as one
    /// merged object, not as two objects with a gap. Different nets are never
    /// merged. Read from JLCDFM on one board, which lists no
    /// spacing under 0.07 mm; to be calibrated.
    #[serde(default = "default_copper_merge_below_nm")]
    pub copper_merge_below_nm: i64,
    /// Minimum gap from a plated hole's edge to a trace of another net, in
    /// nanometers. JLCPCB's published minimum is 0.28 mm.
    #[serde(default)]
    pub min_pth_to_trace_nm: i64,
    /// Minimum copper gap between a through-hole pad and an SMD pad of a
    /// different part, in nanometers. JLCDFM reports a closer pair as a
    /// Danger; the placement compaction keeps parts 2.1 mm apart courtyard to
    /// courtyard to stay clear of it.
    #[serde(default)]
    pub min_tht_to_smd_nm: i64,
    /// Minimum solder-mask sliver between two openings on the same side, in
    /// nanometers. JLCDFM reports a thinner strip as a Danger; JLCPCB's
    /// published minimum is 0.1 mm.
    #[serde(default)]
    pub min_solder_mask_opening_nm: i64,
    /// Dielectric heights of parallel run two traces must share before
    /// `W-SYNTH-DRC-013` calls it edge coupling. A process-neutral default;
    /// tighter than this and ordinary boards warn.
    #[serde(default = "default_crosstalk_run_multiple")]
    pub crosstalk_run_multiple: i64,
    /// Assumed temperature rise for the ampacity curve (`E-SYNTH-DRC-015`),
    /// in milli-degrees Celsius (`10000` is 10 °C).
    #[serde(default = "default_ampacity_delta_t_milli_c")]
    pub ampacity_delta_t_milli_c: i64,
    /// IR-drop budget for a declared-current net (`W-SYNTH-DRC-017`), in
    /// millivolts. A net whose class declares a plane is carried by the plane
    /// and is not checked.
    #[serde(default = "default_ir_drop_budget_mv")]
    pub ir_drop_budget_mv: i64,
    /// A laser-drilled microvia's drill and finished diameter, in
    /// nanometers. `0` means the process offers no microvia. A microvia lands
    /// on an outer layer and spans one dielectric, so it is the only via that
    /// fits a 0.35 mm ball at 0.8 mm pitch.
    #[serde(default)]
    pub microvia_drill_nm: i64,
    #[serde(default)]
    pub microvia_diameter_nm: i64,
    /// Whether the process fills and caps a via drilled inside an
    /// SMD pad.
    ///
    /// A capability rather than a rule floor. At fine pitch
    /// via-in-pad is the only escape the arithmetic leaves, and on
    /// a process that cannot fill and cap it the same copper is a
    /// solder-bridging defect. A board declares that it needs
    /// via-in-pad; this says whether the tier offers it.
    #[serde(default)]
    pub via_in_pad: bool,
    /// Whether the assembly house places parts on both sides of the board.
    ///
    /// A capability, like [`Self::via_in_pad`]: a board that declares
    /// `requires double_sided_assembly` is placed with its parts split between
    /// the two sides, and this says whether the tier's assembly offers it.
    #[serde(default)]
    pub double_sided_assembly: bool,
    /// How far a filled and capped via's land exceeds its drill, in
    /// nanometers, or `0` where the process does not offer via-in-pad.
    ///
    /// JLCPCB's via-in-pad guide gives the minimum pad as the drill plus
    /// 0.15 mm. A capped via is the pad's own copper, so the ring that rule
    /// leaves (0.075 mm) is not the plated-barrel ring the plain via floor
    /// [`Self::min_annular_ring_nm`] protects. The two floors are different
    /// questions, and a via no wider than this land is judged by the guide.
    #[serde(default)]
    pub via_in_pad_land_extra_nm: i64,
    /// The smallest hole of a filled and capped via-in-pad, in nanometers, or
    /// `0` where it is the same as [`Self::min_drill_diameter_nm`].
    ///
    /// A floor of its own because the two holes are different purchases.
    /// [`Self::min_drill_diameter_nm`] is the hole of every ordinary via the
    /// routers place; this one is only the hole a via may have inside a pad
    /// of a component that declares `escape { method underpad }`, on a board
    /// that `requires via_in_pad`.
    ///
    /// Source: JLCPCB's PCB capabilities
    /// (<https://jlcpcb.com/capabilities/pcb-capabilities>), "Min. via hole
    /// size / diameter": on a multilayer board 0.15 mm hole and 0.25 mm via
    /// diameter; the diameter is to be 0.1 mm larger than the hole, 0.15 mm
    /// preferred; "0.1mm or 0.15mm hole size with any size via diameter ...
    /// will cost more". The same page gives via-in-pad, epoxy filled and
    /// capped, as the default for six layers and above, for via diameters of
    /// 0.15 to 0.55 mm. With the 0.15 mm land allowance of
    /// [`Self::via_in_pad_land_extra_nm`] that is a 0.30 mm land on a 0.15 mm
    /// hole, 0.05 mm narrower than the 0.35 mm land of a 0.2 mm hole, which
    /// is what a 0.4 mm pad pitch needs.
    #[serde(default)]
    pub via_in_pad_min_drill_nm: i64,
    /// Layer counts this process is offered for, or empty for any.
    ///
    /// A surcharged tier is quoted against a stackup, not sold outright:
    /// JLCPCB offers the 0.2 mm drill on multilayer builds, but not on a
    /// 2-layer one. Without this the name alone selected the process, so a
    /// 2-layer board could declare `jlc-advanced`, clear the 0.2 mm and
    /// via-in-pad checks against a floor no fabricator had agreed to, and be
    /// reported fabrication-ready. The capability descriptor advertised the
    /// restriction; nothing enforced it.
    #[serde(default)]
    pub supported_layers: Vec<u32>,
    /// Clearance by voltage difference (`E-SYNTH-DRC-025`). Defaults to the
    /// IPC-2221B Table 6-1 spacing with no coating.
    #[serde(default)]
    pub voltage_clearance: VoltageClearanceRules,
}

/// How the board's outer copper is protected, which picks the IPC-2221B
/// column for external conductors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coating {
    /// Bare outer copper at sea level to 3050 m (IPC-2221B column B2).
    #[default]
    None,
    /// A permanent polymer coating over the conductors (column B4).
    Polymer,
}

/// One row of a voltage-clearance table: the spacing required for a voltage
/// difference up to `up_to_mv`, in nanometres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearanceRow {
    pub up_to_mv: i64,
    /// Inner-layer conductors (IPC-2221B B1).
    pub internal_nm: i64,
    /// Bare outer conductors (B2).
    pub external_nm: i64,
    /// Coated outer conductors (B4).
    pub coated_nm: i64,
}

/// Voltage-aware clearance rules: the spacing table, the board coating and
/// the margin an unprotected input rail adds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoltageClearanceRules {
    /// Rows in ascending `up_to_mv`.
    #[serde(default = "ipc_2221b_table")]
    pub table: Vec<ClearanceRow>,
    /// Spacing per volt past the last row, `(internal, external, coated)`,
    /// in nanometres per volt of the whole difference.
    #[serde(default = "ipc_2221b_per_volt")]
    pub beyond_nm_per_v: (i64, i64, i64),
    #[serde(default)]
    pub coating: Coating,
    /// Extra spacing round a rail that reaches the board from a connector
    /// without passing a fuse or eFuse, in nanometres. Surge and hot-plug
    /// transients on such a rail are not limited by anything on the board.
    #[serde(default = "default_unprotected_margin_nm")]
    pub unprotected_margin_nm: i64,
    /// The margin applies to an unprotected rail at or above this voltage, in
    /// millivolts. A 5 V USB rail is a limited-energy source; a 12 V or 24 V
    /// adapter or vehicle input is not.
    #[serde(default = "default_unprotected_min_mv")]
    pub unprotected_min_mv: i64,
}

impl Default for VoltageClearanceRules {
    fn default() -> Self {
        Self {
            table: ipc_2221b_table(),
            beyond_nm_per_v: ipc_2221b_per_volt(),
            coating: Coating::None,
            unprotected_margin_nm: default_unprotected_margin_nm(),
            unprotected_min_mv: default_unprotected_min_mv(),
        }
    }
}

impl VoltageClearanceRules {
    /// The table spacing for a voltage difference of `delta_mv` on an inner
    /// (`internal`) or outer layer, in nanometres.
    #[must_use]
    pub fn table_nm(&self, delta_mv: i64, internal: bool) -> i64 {
        let delta_mv = delta_mv.abs();
        let pick = |row: &ClearanceRow| {
            if internal {
                row.internal_nm
            } else if self.coating == Coating::Polymer {
                row.coated_nm
            } else {
                row.external_nm
            }
        };
        if let Some(row) = self.table.iter().find(|row| delta_mv <= row.up_to_mv) {
            return pick(row);
        }
        let (inner, outer, coated) = self.beyond_nm_per_v;
        let rate = if internal {
            inner
        } else if self.coating == Coating::Polymer {
            coated
        } else {
            outer
        };
        rate * delta_mv / 1000
    }
}

/// IPC-2221B Table 6-1, columns B1 (internal), B2 (external, uncoated, sea
/// level to 3050 m) and B4 (external, permanent polymer coating).
#[must_use]
pub fn ipc_2221b_table() -> Vec<ClearanceRow> {
    [
        (15, 0.05, 0.1, 0.05),
        (30, 0.05, 0.1, 0.05),
        (50, 0.1, 0.6, 0.13),
        (100, 0.1, 0.6, 0.13),
        (150, 0.2, 0.6, 0.4),
        (170, 0.2, 1.25, 0.4),
        (250, 0.2, 1.25, 0.4),
        (300, 0.2, 1.25, 0.4),
        (500, 0.25, 2.5, 0.8),
    ]
    .into_iter()
    .map(|(v, b1, b2, b4)| ClearanceRow {
        up_to_mv: v * 1000,
        internal_nm: mm_to_nm(b1),
        external_nm: mm_to_nm(b2),
        coated_nm: mm_to_nm(b4),
    })
    .collect()
}

/// IPC-2221B Table 6-1's per-volt spacing above 500 V: 0.0025, 0.005 and
/// 0.00305 mm/V.
#[must_use]
pub const fn ipc_2221b_per_volt() -> (i64, i64, i64) {
    (2_500, 5_000, 3_050)
}

fn default_unprotected_margin_nm() -> i64 {
    mm_to_nm(0.2)
}

const fn default_unprotected_min_mv() -> i64 {
    6_000
}

/// Where the limits a board is held to come from
/// ([`ManufacturerProfile::resolve_for_board`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum LimitsSource {
    /// A manufacturer the board names, resolved to a built-in profile.
    /// `profile` differs from `declared` where the name is written loosely,
    /// is not known, or is a process not sold for the board's layer count.
    Manufacturer { declared: String, profile: String },
    /// A manufacturer the board names and the source defines. `defaulted`
    /// are the limits its definition leaves out, taken from
    /// `default_profile`.
    DefinedManufacturer {
        name: String,
        default_profile: String,
        defaulted: Vec<String>,
    },
    /// The design's own `limits { … }`, with no manufacturer named.
    /// `defaulted` are the limits it leaves out, taken from
    /// `default_profile`.
    DesignLimits {
        default_profile: String,
        defaulted: Vec<String>,
    },
    /// The default profile: the design names no manufacturer and states no
    /// limits.
    DefaultProfile { profile: String },
}

impl std::fmt::Display for LimitsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rest = |f: &mut std::fmt::Formatter<'_>, defaulted: &[String], from: &str| {
            if defaulted.is_empty() {
                write!(f, "; figures it has no limit for are from `{from}`")
            } else {
                write!(
                    f,
                    "; not stated, so from `{from}`: {}",
                    defaulted.join(", ")
                )
            }
        };
        match self {
            Self::Manufacturer { declared, profile } if declared == profile => {
                write!(f, "the named manufacturer `{declared}`")
            }
            Self::Manufacturer { declared, profile } => {
                write!(
                    f,
                    "the named manufacturer `{declared}` (profile `{profile}`)"
                )
            }
            Self::DefinedManufacturer {
                name,
                default_profile,
                defaulted,
            } => {
                write!(f, "the named manufacturer `{name}`, defined in the design")?;
                rest(f, defaulted, default_profile)
            }
            Self::DesignLimits {
                default_profile,
                defaulted,
            } => {
                write!(f, "the design's own limits")?;
                rest(f, defaulted, default_profile)
            }
            Self::DefaultProfile { profile } => write!(
                f,
                "the default profile `{profile}` (the design names no manufacturer and states no limits)"
            ),
        }
    }
}

/// The limits `limits` leaves out, by name.
fn unstated(limits: &synth_ir::DesignLimits) -> Vec<String> {
    limits
        .entries()
        .iter()
        .filter(|(_, stated)| stated.is_none())
        .map(|(name, _)| (*name).to_string())
        .collect()
}

impl ManufacturerProfile {
    /// Each limit a design can state, by the name the source gives it, as
    /// this profile has it, in nanometres.
    #[must_use]
    pub fn stated_limits_nm(&self) -> [(&'static str, i64); 8] {
        [
            ("min_trace_width", self.min_trace_width_nm),
            ("min_clearance", self.min_copper_clearance_nm),
            ("min_via_diameter", self.min_via_diameter_nm()),
            ("min_drill", self.min_drill_diameter_nm),
            ("min_annular_ring", self.min_annular_ring_nm),
            ("min_pth_annular_ring", self.pth_annular_ring_nm()),
            ("min_hole_clearance", self.min_drill_to_copper_nm),
            ("min_edge_clearance", self.min_copper_to_edge_nm),
        ]
    }

    /// Whether this process is offered for a board of `layers`.
    ///
    /// A profile that names no layer counts is offered for all of them, which
    /// is every stock tier: the floors they carry are the fabricator's
    /// baseline and do not depend on the stackup.
    #[must_use]
    pub fn supports_layers(&self, layers: u32) -> bool {
        self.supported_layers.is_empty() || self.supported_layers.contains(&layers)
    }

    /// The clearance a net class takes, and the router works to, where the
    /// design declares none: the profile's everyday figure, never under its
    /// minimum.
    #[must_use]
    pub fn routing_clearance_nm(&self) -> i64 {
        self.default_clearance_nm.max(self.min_copper_clearance_nm)
    }

    /// The narrowest track Synth draws where the design asks for nothing
    /// finer: the profile's everyday figure, never under its minimum.
    #[must_use]
    pub fn routing_trace_width_nm(&self) -> i64 {
        self.default_trace_width_nm.max(self.min_trace_width_nm)
    }

    /// The ring a part's plated hole needs: the profile's own figure, and
    /// never less than a via's.
    #[must_use]
    pub fn pth_annular_ring_nm(&self) -> i64 {
        self.min_pth_annular_ring_nm.max(self.min_annular_ring_nm)
    }

    /// From how many copper layers JLCPCB's page calls a board "multilayer"
    /// and quotes it other limits than a 1- or 2-layer board.
    pub const JLC_MULTILAYER_FROM: u32 = 4;

    /// This JLCPCB process on a multilayer board.
    ///
    /// JLCPCB's capabilities page
    /// (<https://jlcpcb.com/capabilities/pcb-capabilities>, read 2026-12-27)
    /// quotes two rows by layer count, for 1 oz copper:
    ///
    /// - "Min. track width and spacing": 1- and 2-layer 0.10 / 0.10 mm,
    ///   multilayer 0.09 / 0.09 mm.
    /// - "PTH annular ring": 2-layer absolute minimum 0.18 mm, multilayer
    ///   absolute minimum 0.15 mm.
    ///
    /// A limit that is already stricter than the multilayer figure is kept:
    /// this never loosens what a tier set on purpose.
    #[must_use]
    fn jlc_multilayer(mut self) -> Self {
        self.min_trace_width_nm = self.min_trace_width_nm.min(mm_to_nm(0.09));
        self.min_copper_clearance_nm = self.min_copper_clearance_nm.min(mm_to_nm(0.09));
        if self.min_pth_annular_ring_nm > 0 {
            self.min_pth_annular_ring_nm = self.min_pth_annular_ring_nm.min(mm_to_nm(0.15));
        }
        self
    }

    /// From how many copper layers JLCPCB fills and caps a via in a pad as
    /// part of the ordinary build.
    ///
    /// Its capabilities page
    /// (<https://jlcpcb.com/capabilities/pcb-capabilities>, read 2026-12-28),
    /// "JLCPCB Via-in-Pad Process": "This process is the default for 6-layer
    /// and above multilayer boards." Its via-covering article
    /// (<https://jlcpcb.com/help/article/pcb-via-covering>): "For our 6-layer
    /// and above multi-layer boards, resin filling is now available for
    /// free."
    pub const JLC_FILLS_VIAS_FROM: u32 = 6;

    /// This JLCPCB process on a board of six layers or more: a via in a pad
    /// is filled and capped whatever tier was named, so the capability is
    /// there. No hole or track gets finer by it. The land allowance is the
    /// one [`Self::jlc_filled_via`] states for the same process.
    #[must_use]
    fn jlc_fills_vias(mut self) -> Self {
        self.via_in_pad = true;
        if self.via_in_pad_land_extra_nm == 0 {
            self.via_in_pad_land_extra_nm = mm_to_nm(0.15);
        }
        self
    }

    /// The widest via, in nanometers, that is judged as a filled and capped
    /// via-in-pad rather than against the plain via ring floor: the minimum
    /// drill plus the process's land allowance. `None` where the process
    /// does not offer via-in-pad.
    ///
    /// It is also the land of the via-in-pad Synth itself places, on the
    /// ordinary [`Self::min_drill_diameter_nm`] hole, so it does not move with
    /// [`Self::via_in_pad_min_drill_nm`]: a finer hole widens what is
    /// accepted, down to [`Self::via_in_pad_min_land_nm`], and changes no via
    /// already on a board.
    #[must_use]
    pub fn via_in_pad_land_nm(&self) -> Option<i64> {
        (self.via_in_pad && self.via_in_pad_land_extra_nm > 0)
            .then_some(self.min_drill_diameter_nm + self.via_in_pad_land_extra_nm)
    }

    /// The smallest hole, in nanometers, a filled and capped via-in-pad may
    /// have: [`Self::via_in_pad_min_drill_nm`] where the process states one
    /// and offers via-in-pad, and never above the ordinary
    /// [`Self::min_drill_diameter_nm`], which is the answer everywhere else.
    #[must_use]
    pub fn via_in_pad_drill_nm(&self) -> i64 {
        if self.via_in_pad && self.via_in_pad_land_extra_nm > 0 && self.via_in_pad_min_drill_nm > 0
        {
            self.via_in_pad_min_drill_nm.min(self.min_drill_diameter_nm)
        } else {
            self.min_drill_diameter_nm
        }
    }

    /// The narrowest land, in nanometers, a filled and capped via-in-pad may
    /// have: the via-in-pad drill floor plus the process's land allowance.
    /// `None` where the process does not offer via-in-pad.
    #[must_use]
    pub fn via_in_pad_min_land_nm(&self) -> Option<i64> {
        self.via_in_pad_land_nm()
            .map(|_| self.via_in_pad_drill_nm() + self.via_in_pad_land_extra_nm)
    }

    /// Whether a via of this drill and land is one the process builds as a
    /// filled and capped via-in-pad: a hole no finer than
    /// [`Self::via_in_pad_drill_nm`], and a land of at least the hole plus the
    /// allowance and no wider than [`Self::via_in_pad_land_nm`]. Where the via
    /// sits, and whether the board asked for the process, is the caller's to
    /// establish.
    #[must_use]
    pub fn builds_via_in_pad(&self, drill_nm: i64, land_nm: i64) -> bool {
        self.via_in_pad_land_nm().is_some_and(|widest| {
            drill_nm >= self.via_in_pad_drill_nm()
                && land_nm >= drill_nm + self.via_in_pad_land_extra_nm
                && land_nm <= widest
        })
    }
}

fn default_copper_merge_below_mm() -> f64 {
    0.07
}

fn default_copper_merge_below_nm() -> i64 {
    mm_to_nm(default_copper_merge_below_mm())
}

fn default_pad_to_pad_danger_mm() -> f64 {
    0.10
}

fn default_pad_to_pad_danger_nm() -> i64 {
    mm_to_nm(default_pad_to_pad_danger_mm())
}

fn default_min_pad_to_pad_mm() -> f64 {
    0.15
}

fn default_min_pad_to_pad_nm() -> i64 {
    mm_to_nm(default_min_pad_to_pad_mm())
}

fn default_min_pth_to_trace_mm() -> f64 {
    0.28
}

fn default_min_pth_to_trace_nm() -> i64 {
    mm_to_nm(default_min_pth_to_trace_mm())
}

fn default_min_silk_width_mm() -> f64 {
    0.15
}

fn default_min_silk_width_nm() -> i64 {
    mm_to_nm(default_min_silk_width_mm())
}

fn default_min_silk_to_pad_mm() -> f64 {
    0.15
}

fn default_min_silk_to_hole_mm() -> f64 {
    0.15
}

fn default_min_silk_to_hole_nm() -> i64 {
    mm_to_nm(default_min_silk_to_hole_mm())
}

fn default_min_silk_to_pad_nm() -> i64 {
    mm_to_nm(default_min_silk_to_pad_mm())
}

const fn default_crosstalk_run_multiple() -> i64 {
    10
}

const fn default_ampacity_delta_t_milli_c() -> i64 {
    10_000
}

const fn default_ir_drop_budget_mv() -> i64 {
    50
}

impl ManufacturerProfile {
    /// JLCPCB's standard process, at the sizes it builds without a surcharge.
    ///
    /// Every figure is from JLCPCB's capabilities page
    /// (<https://jlcpcb.com/capabilities/pcb-capabilities>, read three times
    /// on 2026-12-27; <https://jlcpcb.com/capabilities/Capabilities> serves
    /// the same table), for 1 oz copper. The row is named beside each. These
    /// are the 1- and 2-layer figures; [`Self::for_layers`] gives a board of
    /// four layers or more the multilayer ones.
    ///
    /// The profile is what the fabricator builds, not what a design should
    /// aim for: a net class keeps its own wider track and clearance, and
    /// only a place that cannot be routed otherwise, such as the fan-out of
    /// a fine-pitch package, goes down to these.
    ///
    /// Until 2026-12-27 this held 0.127 mm track and spacing and one 0.13 mm
    /// ring for vias and part holes alike, with no source. That was stricter
    /// than the page on tracks and spacing, which left a 0.8 mm-pitch BGA
    /// with no room to escape between its vias, and looser than the page on
    /// the ring of a part's hole, which passed pads JLCPCB lists as below
    /// its minimum.
    ///
    /// V1's default; the `synth drc` CLI uses this when no
    /// `--profile <path>` flag is supplied.
    #[must_use]
    pub fn jlc_standard() -> Self {
        Self {
            name: "jlc-standard".to_string(),
            // A stock tier is the fabricator's baseline and is offered on
            // every stackup.
            supported_layers: Vec::new(),
            // "Min. track width and spacing (1 oz)": 1- and 2-layer
            // 0.10 / 0.10 mm (4 / 4 mil).
            min_trace_width_nm: mm_to_nm(0.10),
            min_copper_clearance_nm: mm_to_nm(0.10),
            // "Pad to track clearance (1 oz): Min. 0.1 mm (stay well above
            // if possible)". 5 mil is the everyday figure Synth has always
            // routed at; only a place with no other way goes under it.
            default_clearance_nm: mm_to_nm(0.127),
            default_trace_width_nm: mm_to_nm(0.127),
            // "Copper clearance from routed board edges: >= 0.2 mm". It
            // recommends 0.3 mm; the profile holds what it builds.
            min_copper_to_edge_nm: mm_to_nm(0.2),
            // "Preferred Min. Via hole size: 0.2mm". The smallest it drills
            // is 0.15 mm, and "0.1mm or 0.15mm hole size with any size via
            // diameter ... will cost more": that is `jlc-advanced`.
            min_drill_diameter_nm: mm_to_nm(0.2),
            // "0.2mm or 0.25mm hole size with via diameter less than 0.45mm,
            // will cost more": the smallest via without a surcharge is a
            // 0.2 mm hole in a 0.45 mm pad, a 0.125 mm ring.
            min_annular_ring_nm: mm_to_nm(0.125),
            // "PTH annular ring", 2-layer, 1 oz: "Recommended 0.25 mm or
            // above; absolute minimum 0.18 mm".
            min_pth_annular_ring_nm: mm_to_nm(0.18),
            design_via_diameter_nm: 0,
            microvia_drill_nm: 0,
            microvia_diameter_nm: 0,
            // "Via hole to Track: 0.2mm" and "NPTH to Track: 0.2mm".
            min_drill_to_copper_nm: mm_to_nm(0.2),
            min_silk_to_pad_nm: default_min_silk_to_pad_nm(),
            min_silk_to_hole_nm: default_min_silk_to_hole_nm(),
            min_silk_width_nm: default_min_silk_width_nm(),
            min_pad_to_pad_nm: default_min_pad_to_pad_nm(),
            pad_to_pad_danger_nm: default_pad_to_pad_danger_nm(),
            copper_merge_below_nm: default_copper_merge_below_nm(),
            min_pth_to_trace_nm: default_min_pth_to_trace_nm(),
            min_tht_to_smd_nm: mm_to_nm(2.1),
            min_solder_mask_opening_nm: mm_to_nm(0.1),
            crosstalk_run_multiple: default_crosstalk_run_multiple(),
            ampacity_delta_t_milli_c: default_ampacity_delta_t_milli_c(),
            ir_drop_budget_mv: default_ir_drop_budget_mv(),
            voltage_clearance: VoltageClearanceRules::default(),
            via_in_pad: false,
            // Source: JLCPCB "PCB assembly capabilities"
            // (https://jlcpcb.com/capabilities/pcb-assembly-capabilities), Assembly
            // Types table: Standard PCBA is "Single & double sided placement
            // (SMT/Thru-hole)", Economic PCBA is "Single sided placement". Its price
            // page (https://jlcpcb.com/help/article/pcb-assembly-price) lists a
            // double-side setup and stencil fee for Standard PCBA only. So this is
            // true for the Standard PCBA tier; a board that orders Economic PCBA
            // cannot place both sides. Both pages were read on 2026-12-07.
            double_sided_assembly: true,
            via_in_pad_land_extra_nm: 0,
            via_in_pad_min_drill_nm: 0,
        }
    }

    /// PCBWay standard 2-layer / 4-layer tier:
    /// 0.15 mm trace, 0.15 mm clearance, 0.3 mm board edge,
    /// 0.3 mm drill, 0.15 mm annular ring, 0.2 mm drill-to-copper.
    #[must_use]
    pub fn pcbway_standard() -> Self {
        let drill_to_copper_nm = mm_to_nm(0.2);
        Self {
            name: "pcbway-standard".to_string(),
            // A stock tier is the fabricator's baseline and is offered on
            // every stackup.
            supported_layers: Vec::new(),
            min_trace_width_nm: mm_to_nm(0.15),
            min_copper_clearance_nm: mm_to_nm(0.15),
            default_clearance_nm: 0,
            default_trace_width_nm: 0,
            min_copper_to_edge_nm: mm_to_nm(0.3),
            min_drill_diameter_nm: mm_to_nm(0.3),
            min_annular_ring_nm: mm_to_nm(0.15),
            min_pth_annular_ring_nm: 0,
            design_via_diameter_nm: 0,
            microvia_drill_nm: 0,
            microvia_diameter_nm: 0,
            min_drill_to_copper_nm: drill_to_copper_nm,
            // The silk and pad-spacing figures are JLCPCB's and JLCDFM's. This
            // fab's are not known here, so the DFM rules are not run (0) rather
            // than graded against another fab's number. Plated hole to trace
            // uses the fab's own drill-to-copper floor.
            min_silk_to_pad_nm: 0,
            min_silk_to_hole_nm: 0,
            min_silk_width_nm: 0,
            min_pad_to_pad_nm: 0,
            pad_to_pad_danger_nm: 0,
            copper_merge_below_nm: default_copper_merge_below_nm(),
            min_pth_to_trace_nm: drill_to_copper_nm,
            min_tht_to_smd_nm: 0,
            min_solder_mask_opening_nm: 0,
            crosstalk_run_multiple: default_crosstalk_run_multiple(),
            ampacity_delta_t_milli_c: default_ampacity_delta_t_milli_c(),
            ir_drop_budget_mv: default_ir_drop_budget_mv(),
            voltage_clearance: VoltageClearanceRules::default(),
            via_in_pad: false,
            double_sided_assembly: false,
            via_in_pad_land_extra_nm: 0,
            via_in_pad_min_drill_nm: 0,
        }
    }

    /// OSHPark 4-layer tier:
    /// 0.125 mm trace, 0.125 mm clearance, 0.3 mm board edge,
    /// 0.25 mm drill, 0.125 mm annular ring, 0.2 mm drill-to-copper.
    #[must_use]
    pub fn oshpark_4layer() -> Self {
        let drill_to_copper_nm = mm_to_nm(0.2);
        Self {
            name: "oshpark-4layer".to_string(),
            // A stock tier is the fabricator's baseline and is offered on
            // every stackup.
            supported_layers: Vec::new(),
            min_trace_width_nm: mm_to_nm(0.125),
            min_copper_clearance_nm: mm_to_nm(0.125),
            default_clearance_nm: 0,
            default_trace_width_nm: 0,
            min_copper_to_edge_nm: mm_to_nm(0.3),
            min_drill_diameter_nm: mm_to_nm(0.25),
            min_annular_ring_nm: mm_to_nm(0.125),
            min_pth_annular_ring_nm: 0,
            design_via_diameter_nm: 0,
            microvia_drill_nm: 0,
            microvia_diameter_nm: 0,
            min_drill_to_copper_nm: drill_to_copper_nm,
            // DFM floors unknown for this fab: not run, as in pcbway_standard.
            min_silk_to_pad_nm: 0,
            min_silk_to_hole_nm: 0,
            min_silk_width_nm: 0,
            min_pad_to_pad_nm: 0,
            pad_to_pad_danger_nm: 0,
            copper_merge_below_nm: default_copper_merge_below_nm(),
            min_pth_to_trace_nm: drill_to_copper_nm,
            min_tht_to_smd_nm: 0,
            min_solder_mask_opening_nm: 0,
            crosstalk_run_multiple: default_crosstalk_run_multiple(),
            ampacity_delta_t_milli_c: default_ampacity_delta_t_milli_c(),
            ir_drop_budget_mv: default_ir_drop_budget_mv(),
            voltage_clearance: VoltageClearanceRules::default(),
            via_in_pad: false,
            double_sided_assembly: false,
            via_in_pad_land_extra_nm: 0,
            via_in_pad_min_drill_nm: 0,
        }
    }

    /// JLCPCB's standard tier with the resin-filled-via option
    /// taken: the same geometric floors, plus a process that fills
    /// and caps a via inside an SMD pad.
    ///
    /// The floors are deliberately identical to
    /// [`Self::jlc_standard`]. Filling a via buys the capability
    /// and not a finer drill or a narrower track, so a board that
    /// names this tier to reach via-in-pad is not also granted
    /// geometry it never paid for.
    #[must_use]
    pub fn jlc_filled_via() -> Self {
        Self {
            name: "jlc-filled-via".to_string(),
            via_in_pad: true,
            // Same source and tier as `jlc_standard`: Standard PCBA places both
            // sides; filled vias are a fabrication option and change nothing here.
            double_sided_assembly: true,
            via_in_pad_land_extra_nm: mm_to_nm(0.15),
            // Filled/capped via-in-pad holes can be 0.15 mm on JLCPCB's
            // multilayer process; ordinary through vias retain the standard
            // drill floor.
            via_in_pad_min_drill_nm: mm_to_nm(0.15),
            // JLCPCB's current capability table offers filled/capped
            // via-in-pad as the default process on 6-layer and higher
            // multilayer builds. Four-layer boards can order it as an option.
            // Do not grant the process on ordinary two-layer boards.
            supported_layers: (4..=32).step_by(2).collect(),
            ..Self::jlc_standard()
        }
    }

    /// The built-in profiles that offer via-in-pad, by the name a board writes
    /// in `manufacturer "<name>"`. The test beside this keeps it true.
    pub const OFFERING_VIA_IN_PAD: &'static [&'static str] =
        &["jlc-filled-via", "jlc-advanced", "jlc-hdi"];

    /// The built-in profiles whose assembly places parts on both sides, by the
    /// name a board writes in `manufacturer "<name>"`. The test beside this keeps
    /// it true.
    ///
    /// JLCPCB offers it on its Standard PCBA tier only, not Economic PCBA; see the
    /// source note on [`Self::jlc_standard`]. A profile names the fabrication
    /// tier, so a board that orders Economic PCBA must not rely on this.
    pub const OFFERING_DOUBLE_SIDED_ASSEMBLY: &'static [&'static str] =
        &["jlc-standard", "jlc-filled-via", "jlc-advanced", "jlc-hdi"];

    /// JLCPCB's advanced tier: the filled-via process plus the 0.2 mm
    /// minimum via hole, which JLCPCB offers on four- and six-layer builds
    /// at a surcharge.
    ///
    /// Only the drill moves. The trace, clearance, edge and annular-ring
    /// floors stay where [`Self::jlc_standard`] put them, for the same
    /// reason [`Self::jlc_filled_via`] does not widen them: a board that
    /// names this tier to reach a finer hole is not also granted geometry it
    /// never paid for.
    ///
    /// A filled and capped via-in-pad may be finer still: 0.15 mm, the
    /// smallest via hole JLCPCB's capability page
    /// (<https://jlcpcb.com/capabilities/pcb-capabilities>) gives for a
    /// multilayer board, with a 0.30 mm land. That is
    /// [`Self::via_in_pad_min_drill_nm`], and it is a floor of its own: the
    /// 0.2 mm hole stays the size of every ordinary via, and of the
    /// via-in-pad Synth places itself. It is what a 0.4 mm-pitch pad row
    /// needs, such as a micro HDMI socket's, where the 0.35 mm land of a
    /// 0.2 mm hole is too wide to keep 0.127 mm from the next pad.
    ///
    /// What needs it: a module whose stock footprint drills its own thermal
    /// vias finer than the standard floor. Every KiCad ESP32-WROOM-32
    /// variant does — twelve 0.2 mm holes in the ground paddle, and because
    /// they sit inside pad 39 they also need the fill, which is why this
    /// builds on the filled-via tier rather than on the plain one. Their
    /// pads are 0.6 mm across, so the 0.13 mm ring floor is already clear
    /// and does not have to move with the drill.
    #[must_use]
    pub fn jlc_advanced() -> Self {
        Self {
            name: "jlc-advanced".to_string(),
            // JLCPCB's via-in-pad guide: a 0.10 mm laser drill with a
            // 0.25 mm land fits the 0.35 mm ball of a 0.8 mm BGA.
            microvia_drill_nm: mm_to_nm(0.1),
            microvia_diameter_nm: mm_to_nm(0.25),
            min_drill_diameter_nm: mm_to_nm(0.2),
            // "Min. Via hole size/diameter: 0.15/0.25mm", and "0.1mm or
            // 0.15mm hole size with any size via diameter ... will cost
            // more". Synth takes the finer hole for a filled and capped
            // via-in-pad only; every ordinary via keeps the 0.2 mm one.
            via_in_pad_min_drill_nm: mm_to_nm(0.15),
            // JLCPCB's capability table (https://jlcpcb.com/capabilities/Capabilities)
            // quotes 3.5 mil (0.09 mm) trace and space on multilayer boards,
            // against 5 mil (0.127 mm) on 1- and 2-layer boards.
            // The figure is for standard 1 oz outer copper; the profile has no
            // notion of copper weight, so a stackup that declares heavier outer
            // copper needs wider tracks than this floor allows.
            min_trace_width_nm: mm_to_nm(0.09),
            min_copper_clearance_nm: mm_to_nm(0.09),
            // "PTH annular ring", multilayer, 1 oz: "absolute minimum
            // 0.15 mm".
            min_pth_annular_ring_nm: mm_to_nm(0.15),
            // JLCPCB supports up to 32 copper layers. Advanced multilayer
            // geometry applies to the even layer counts from 4 through 32.
            supported_layers: (4..=32).step_by(2).collect(),
            ..Self::jlc_filled_via()
        }
    }

    /// JLCPCB's HDI microvia tier: 0.1 mm laser drill, 0.075 mm annular ring,
    /// 0.1 mm track/clearance, 0.15 mm copper-to-hole, with the filled/capped
    /// via-in-pad process. JLCPCB sells HDI from 4 to 24 layers
    /// (<https://jlcpcb.com/pcb-fabrication/hdi-pcb>); the profile supports
    /// the even layer counts from 4 through 24.
    ///
    /// This is the tier a 0.4 mm-pitch package needs: the 0.25 mm via it
    /// yields is the largest that can sit at a 0.4 mm pitch with the 0.1 mm
    /// clearance the tier allows.
    #[must_use]
    pub fn jlc_hdi() -> Self {
        Self {
            name: "jlc-hdi".to_string(),
            min_trace_width_nm: mm_to_nm(0.1),
            min_copper_clearance_nm: mm_to_nm(0.1),
            // A board that buys this tier is drawn at its figures.
            default_trace_width_nm: 0,
            default_clearance_nm: 0,
            min_copper_to_edge_nm: mm_to_nm(0.2),
            min_drill_diameter_nm: mm_to_nm(0.1),
            min_annular_ring_nm: mm_to_nm(0.075),
            design_via_diameter_nm: 0,
            min_drill_to_copper_nm: mm_to_nm(0.15),
            supported_layers: (4..=24).step_by(2).collect(),
            via_in_pad: true,
            ..Self::jlc_advanced()
        }
    }

    /// Select a built-in profile by string name.
    ///
    /// The fabricator tiers match on a substring, because a board writes a
    /// vendor's name loosely ("pcbway", "PCBWay standard") and the tier is the
    /// same either way. `jlc-filled-via`, `jlc-advanced` and `jlc-hdi` do not:
    /// each is one named process option rather than a vendor, so each is
    /// matched exactly. A substring would hand a surcharged process to any
    /// future profile whose name happened to contain the word, and a board
    /// gets the tier it named or the conservative floor, never a better one by
    /// accident. A name this does not recognise falls back to
    /// `jlc-standard`, the most conservative floor.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower == Self::jlc_hdi().name {
            Self::jlc_hdi()
        } else if lower == Self::jlc_advanced().name {
            Self::jlc_advanced()
        } else if lower == Self::jlc_filled_via().name {
            Self::jlc_filled_via()
        } else if lower.contains("pcbway") {
            Self::pcbway_standard()
        } else if lower.contains("oshpark") {
            Self::oshpark_4layer()
        } else {
            Self::jlc_standard()
        }
    }

    /// Whether [`Self::from_name`] resolves `name` on purpose.
    ///
    /// A name it does not recognise is not refused, it takes the
    /// `jlc-standard` floor, so a misspelled tier (`jlcpcb_advanced` for
    /// `jlc-advanced`) is judged against a floor the author did not choose
    /// and nothing says so. This is the question a validator asks to say so.
    /// A vendor written loosely (`jlcpcb`, `PCBWay standard`) is recognised:
    /// that is the case the substring matching exists for.
    #[must_use]
    pub fn recognises_name(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        [
            Self::jlc_hdi().name,
            Self::jlc_advanced().name,
            Self::jlc_filled_via().name,
            Self::jlc_standard().name,
        ]
        .contains(&lower)
            || lower == "jlcpcb"
            || lower == "jlc"
            || lower.contains("pcbway")
            || lower.contains("oshpark")
    }

    /// Resolve a declared manufacturer for a board of `layers`, refusing to
    /// hand back a process the fabricator does not sell for that stackup.
    ///
    /// [`Self::from_name`] answers "what is this name", which is the right
    /// question when printing a catalogue and the wrong one when deciding
    /// what geometry a board may be judged against. `E-SYNTH-PROCESS-006`
    /// reports the mismatch, but it only fires through the validator: every
    /// other consumer -- the exporter's rule file, `synth route`, `synth
    /// export-kicad`, the MCP signal-integrity tool -- called `from_name` and
    /// took the floors it returned. A 2-layer board declaring `jlc-advanced`
    /// was therefore judged against a 0.2 mm drill and via-in-pad on the
    /// direct DRC path, and could be reported fabrication-ready against a
    /// process no fabricator had agreed to.
    ///
    /// An unsupported pairing falls back to [`Self::jlc_standard`], the most
    /// conservative floor, for the same reason an unrecognised name does: a
    /// board gets the tier it can actually buy or the conservative one, never
    /// a better one by accident. The fallback is visible rather than silent,
    /// because `DrcReport` carries the profile's name and it will read
    /// `jlc-standard` where the board said otherwise.
    #[must_use]
    pub fn for_layers(name: &str, layers: u32) -> Self {
        // JLCPCB's ordinary 2/4-layer profile does not offer filled/capped
        // via-in-pad. Its multilayer process does: the capability table lists
        // that process as the default for 6-layer and higher builds. Keep the
        // board's familiar `jlcpcb`/`jlc` manufacturer name and resolve the
        // process from the layer count instead of requiring users to rename
        // the manufacturer to an internal tier name.
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "jlcpcb" | "jlc") && layers >= 6 {
            let mut profile = Self::jlc_filled_via();
            if profile.supports_layers(layers) {
                profile.name = lower;
                return profile;
            }
        }
        let named = Self::from_name(name);
        let profile = if named.supports_layers(layers) {
            named
        } else {
            Self::jlc_standard()
        };
        // JLCPCB quotes a multilayer board finer tracks and a thinner ring
        // round a part's hole than a 1- or 2-layer one.
        let jlc = profile.name.starts_with("jlc-");
        let profile = if jlc && layers >= Self::JLC_MULTILAYER_FROM {
            profile.jlc_multilayer()
        } else {
            profile
        };
        if jlc && layers >= Self::JLC_FILLS_VIAS_FROM {
            profile.jlc_fills_vias()
        } else {
            profile
        }
    }

    /// The profile a board fabricates on, as the router, the exporter and
    /// every check resolve it: [`Self::resolve_for_board`] without the word
    /// on where the limits came from.
    #[must_use]
    pub fn for_board(board: &synth_ir::Board) -> Self {
        Self::resolve_for_board(board).0
    }

    /// The limits a board is held to, and where they come from. This is the
    /// one place that decides it, so no two consumers can disagree.
    ///
    /// In this order:
    ///
    /// 1. A manufacturer the board names always wins. A name the source
    ///    defines (`manufacturer "MyFab" { … }`) gives that definition's
    ///    limits; any other name gives the built-in profile of that name, on
    ///    the board's layer count ([`Self::for_layers`]).
    /// 2. With no manufacturer named, the limits the design states for
    ///    itself (`limits { … }`), whether they are stricter or looser than
    ///    the default profile's.
    /// 3. With neither, the default profile, `jlc-standard`.
    ///
    /// A limit that a definition or a `limits` block leaves out is the
    /// default profile's, and [`LimitsSource`] names each one. Where the
    /// design sets a stricter `minimum` of its own, that holds on top of
    /// whichever of the three applies.
    #[must_use]
    pub fn resolve_for_board(board: &synth_ir::Board) -> (Self, LimitsSource) {
        let default = || Self::for_layers("", board.layers);
        let (mut profile, source) = if let Some(def) = board.manufacturer_def() {
            let base = default();
            let source = LimitsSource::DefinedManufacturer {
                name: def.name.clone(),
                default_profile: base.name.clone(),
                defaulted: unstated(&def.limits),
            };
            (base.with_limits(&def.limits, &def.name), source)
        } else if let Some(declared) = board.manufacturer.as_deref() {
            let profile = Self::for_layers(declared, board.layers);
            let source = LimitsSource::Manufacturer {
                declared: declared.to_string(),
                profile: profile.name.clone(),
            };
            (profile, source)
        } else if board.limits.is_empty() {
            let profile = default();
            let source = LimitsSource::DefaultProfile {
                profile: profile.name.clone(),
            };
            (profile, source)
        } else {
            let base = default();
            let source = LimitsSource::DesignLimits {
                default_profile: base.name.clone(),
                defaulted: unstated(&board.limits),
            };
            (base.with_limits(&board.limits, "design limits"), source)
        };
        let own = &board.minimum;
        for (limit, own) in [
            (&mut profile.min_trace_width_nm, own.trace_width),
            (&mut profile.min_copper_clearance_nm, own.clearance),
            (&mut profile.min_drill_diameter_nm, own.via_drill),
            (&mut profile.design_via_diameter_nm, own.via_diameter),
        ] {
            *limit = own.map_or(*limit, |own| own.0.max(*limit));
        }
        (profile, source)
    }

    /// This profile with each limit the design states put in place of its
    /// own, looser or stricter, and the rest kept. `label` is who states
    /// them; the name records both, since the limits left out, and every
    /// figure the language has no limit for, are still this profile's.
    ///
    /// A smallest via is a hole and the ring round it. Where the design
    /// states a smallest via and no ring, the ring is what that via leaves
    /// round the smallest hole, when that is narrower than this profile's:
    /// stating a 0.4 mm via over a 0.2 mm hole states a 0.1 mm ring. Where it
    /// states all three and they disagree, the hole and the ring hold, as
    /// they do in KiCad, which checks each on its own.
    #[must_use]
    pub fn with_limits(mut self, limits: &synth_ir::DesignLimits, label: &str) -> Self {
        let set = |limit: &mut i64, own: Option<synth_ir::Length>| {
            if let Some(own) = own {
                *limit = own.0;
            }
        };
        set(&mut self.min_trace_width_nm, limits.min_trace_width);
        set(&mut self.min_copper_clearance_nm, limits.min_clearance);
        set(&mut self.min_drill_diameter_nm, limits.min_drill);
        set(&mut self.min_annular_ring_nm, limits.min_annular_ring);
        set(
            &mut self.min_pth_annular_ring_nm,
            limits.min_pth_annular_ring,
        );
        set(&mut self.min_drill_to_copper_nm, limits.min_hole_clearance);
        set(&mut self.min_copper_to_edge_nm, limits.min_edge_clearance);
        if let Some(via) = limits.min_via_diameter {
            let left = (via.0 - self.min_drill_diameter_nm) / 2;
            if limits.min_annular_ring.is_none() && left > 0 {
                self.min_annular_ring_nm = self.min_annular_ring_nm.min(left);
            }
            self.design_via_diameter_nm = via.0;
        }
        self.name = format!("{label} over {}", self.name);
        self
    }

    /// The smallest via: a ring around the smallest drill, or the design's own
    /// minimum where that is larger.
    #[must_use]
    pub fn min_via_diameter_nm(&self) -> i64 {
        (self.min_drill_diameter_nm + 2 * self.min_annular_ring_nm).max(self.design_via_diameter_nm)
    }

    /// The `pad_to_mask_clearance` the KiCad export writes on the board's
    /// `(setup ...)`: JLCPCB's standard process asks for 0.05 mm expansion;
    /// the other tiers keep 0 until their own figures are sourced. Shared so
    /// the native mask-opening rule judges the openings the export writes,
    /// the same ones the DFM rule reads back.
    #[must_use]
    pub fn pad_to_mask_clearance_nm(&self) -> i64 {
        if self.name.contains("jlc") {
            mm_to_nm(0.05)
        } else {
            0
        }
    }

    /// The narrowest trace and the smallest gap, in nm, that an impedance
    /// target's derived geometry may use on `board`: the stricter of
    /// `jlc-standard`'s everyday figures and the board's own profile's
    /// minimums.
    ///
    /// The board's profile is what keeps a derived width buildable: a
    /// PCBWay board (0.15 mm) must never be handed JLC's 0.127 mm. The
    /// `jlc-standard` term keeps the finer HDI tiers from re-deriving the
    /// impedance geometry of boards already routed against it, which would
    /// move their copper. Letting a finer tier derive finer geometry is a
    /// separate, deliberate change.
    #[must_use]
    pub fn impedance_derivation_floors_nm(board: &synth_ir::Board) -> (i64, i64) {
        let (board, standard) = (Self::for_board(board), Self::jlc_standard());
        (
            board
                .min_trace_width_nm
                .max(standard.routing_trace_width_nm()),
            board
                .min_copper_clearance_nm
                .max(standard.routing_clearance_nm()),
        )
    }

    /// Load a profile from a TOML file at `path`. The TOML's
    /// numeric fields use millimetres (`min_trace_width_mm`
    /// rather than `_nm`) — match KiCad's convention so
    /// hand-edited profiles are immediately legible.
    pub fn from_toml_file(path: &std::path::Path) -> Result<Self, ProfileError> {
        let text = std::fs::read_to_string(path).map_err(|source| ProfileError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&text)
    }

    /// Parse a profile from a TOML string. Public for
    /// in-memory tests and the WASM build (no `std::fs`).
    pub fn from_toml_str(text: &str) -> Result<Self, ProfileError> {
        let raw: TomlProfile = toml::from_str(text).map_err(ProfileError::Parse)?;
        Ok(Self {
            name: raw.name,
            supported_layers: raw.supported_layers,
            min_trace_width_nm: mm_to_nm(raw.min_trace_width_mm),
            min_copper_clearance_nm: mm_to_nm(raw.min_copper_clearance_mm),
            default_clearance_nm: mm_to_nm(raw.default_clearance_mm),
            default_trace_width_nm: mm_to_nm(raw.default_trace_width_mm),
            min_copper_to_edge_nm: mm_to_nm(raw.min_copper_to_edge_mm),
            min_drill_diameter_nm: mm_to_nm(raw.min_drill_diameter_mm),
            min_annular_ring_nm: mm_to_nm(raw.min_annular_ring_mm),
            min_pth_annular_ring_nm: mm_to_nm(raw.min_pth_annular_ring_mm),
            design_via_diameter_nm: 0,
            min_drill_to_copper_nm: mm_to_nm(raw.min_drill_to_copper_mm),
            min_silk_to_pad_nm: mm_to_nm(raw.min_silk_to_pad_mm),
            min_silk_to_hole_nm: mm_to_nm(raw.min_silk_to_hole_mm),
            min_silk_width_nm: mm_to_nm(raw.min_silk_width_mm),
            min_pad_to_pad_nm: mm_to_nm(raw.min_pad_to_pad_mm),
            pad_to_pad_danger_nm: mm_to_nm(raw.pad_to_pad_danger_mm),
            copper_merge_below_nm: mm_to_nm(raw.copper_merge_below_mm),
            min_pth_to_trace_nm: mm_to_nm(raw.min_pth_to_trace_mm),
            min_tht_to_smd_nm: mm_to_nm(raw.min_tht_to_smd_mm),
            min_solder_mask_opening_nm: mm_to_nm(raw.min_solder_mask_opening_mm),
            crosstalk_run_multiple: raw.crosstalk_run_multiple,
            ampacity_delta_t_milli_c: raw.ampacity_delta_t_milli_c,
            ir_drop_budget_mv: raw.ir_drop_budget_mv,
            via_in_pad: raw.via_in_pad,
            double_sided_assembly: raw.double_sided_assembly,
            microvia_drill_nm: mm_to_nm(raw.microvia_drill_mm),
            microvia_diameter_nm: mm_to_nm(raw.microvia_diameter_mm),
            via_in_pad_land_extra_nm: mm_to_nm(raw.via_in_pad_land_extra_mm),
            via_in_pad_min_drill_nm: mm_to_nm(raw.via_in_pad_min_drill_mm),
            voltage_clearance: raw.voltage_clearance.map_or_else(
                VoltageClearanceRules::default,
                TomlVoltageClearance::into_rules,
            ),
        })
    }
}

/// `[voltage_clearance]` in a profile TOML, in millimetres and volts.
#[derive(Debug, Deserialize)]
struct TomlVoltageClearance {
    #[serde(default)]
    coating: Coating,
    unprotected_margin_mm: Option<f64>,
    unprotected_min_v: Option<f64>,
    /// Replaces the IPC-2221B rows when present.
    #[serde(default)]
    table: Vec<TomlClearanceRow>,
}

#[derive(Debug, Deserialize)]
struct TomlClearanceRow {
    up_to_v: f64,
    internal_mm: f64,
    external_mm: f64,
    coated_mm: f64,
}

impl TomlVoltageClearance {
    #[allow(clippy::cast_possible_truncation)]
    fn into_rules(self) -> VoltageClearanceRules {
        let defaults = VoltageClearanceRules::default();
        let mut table: Vec<ClearanceRow> = self
            .table
            .iter()
            .map(|row| ClearanceRow {
                up_to_mv: (row.up_to_v * 1000.0).round() as i64,
                internal_nm: mm_to_nm(row.internal_mm),
                external_nm: mm_to_nm(row.external_mm),
                coated_nm: mm_to_nm(row.coated_mm),
            })
            .collect();
        table.sort_by_key(|row| row.up_to_mv);
        VoltageClearanceRules {
            table: if table.is_empty() {
                defaults.table
            } else {
                table
            },
            beyond_nm_per_v: defaults.beyond_nm_per_v,
            coating: self.coating,
            unprotected_margin_nm: self
                .unprotected_margin_mm
                .map_or(defaults.unprotected_margin_nm, mm_to_nm),
            unprotected_min_mv: self
                .unprotected_min_v
                .map_or(defaults.unprotected_min_mv, |v| (v * 1000.0).round() as i64),
        }
    }
}

#[derive(Debug, Deserialize)]
struct TomlProfile {
    name: String,
    #[serde(default)]
    microvia_drill_mm: f64,
    #[serde(default)]
    microvia_diameter_mm: f64,
    min_trace_width_mm: f64,
    min_copper_clearance_mm: f64,
    /// The clearance routed at where the design states none. Left out, the
    /// minimum.
    #[serde(default)]
    default_clearance_mm: f64,
    /// The narrowest track drawn where the design asks for nothing finer.
    /// Left out, the minimum.
    #[serde(default)]
    default_trace_width_mm: f64,
    min_copper_to_edge_mm: f64,
    min_drill_diameter_mm: f64,
    min_annular_ring_mm: f64,
    /// The ring round the plated hole of a part's lead. Left out, a via's.
    #[serde(default)]
    min_pth_annular_ring_mm: f64,
    min_drill_to_copper_mm: f64,
    #[serde(default)]
    min_silk_to_pad_mm: f64,
    #[serde(default)]
    min_silk_to_hole_mm: f64,
    #[serde(default)]
    min_silk_width_mm: f64,
    #[serde(default)]
    min_pad_to_pad_mm: f64,
    #[serde(default)]
    pad_to_pad_danger_mm: f64,
    #[serde(default = "default_copper_merge_below_mm")]
    copper_merge_below_mm: f64,
    #[serde(default)]
    min_pth_to_trace_mm: f64,
    #[serde(default)]
    min_tht_to_smd_mm: f64,
    #[serde(default)]
    min_solder_mask_opening_mm: f64,
    #[serde(default = "default_crosstalk_run_multiple")]
    crosstalk_run_multiple: i64,
    #[serde(default = "default_ampacity_delta_t_milli_c")]
    ampacity_delta_t_milli_c: i64,
    #[serde(default = "default_ir_drop_budget_mv")]
    ir_drop_budget_mv: i64,
    /// Absent from every profile written before the capability
    /// existed, and absence means the process does not offer it.
    #[serde(default)]
    via_in_pad: bool,
    #[serde(default)]
    double_sided_assembly: bool,
    /// Absent means no via-in-pad land allowance.
    #[serde(default)]
    via_in_pad_land_extra_mm: f64,
    /// Absent means a via-in-pad's hole is held to `min_drill_diameter_mm`.
    #[serde(default)]
    via_in_pad_min_drill_mm: f64,
    /// Layer counts the process is offered for; absent means any, which is
    /// what every profile written before this field meant.
    #[serde(default)]
    supported_layers: Vec<u32>,
    #[serde(default)]
    voltage_clearance: Option<TomlVoltageClearance>,
}

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("could not read profile {path:?}: {source}")]
    Read {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not parse profile TOML: {0}")]
    Parse(toml::de::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tier is quoted against a stackup, so the profile has to say which
    /// ones and every stock tier has to stay unconstrained.
    /// JLCPCB fills and caps a via in a pad by default from six layers, on
    /// every tier, and changes no other limit by it.
    #[test]
    fn jlcpcb_offers_via_in_pad_from_six_layers_on_its_ordinary_build() {
        for layers in [2, 4] {
            assert!(!ManufacturerProfile::for_layers("jlcpcb", layers).via_in_pad);
        }
        for layers in [6, 8, 10, 16] {
            let filled = ManufacturerProfile::for_layers("jlcpcb", layers);
            assert!(filled.via_in_pad, "{layers} layers");
            assert!(filled.via_in_pad_land_nm().is_some());
            let four = ManufacturerProfile::for_layers("jlcpcb", 4);
            assert_eq!(filled.min_drill_diameter_nm, four.min_drill_diameter_nm);
            assert_eq!(filled.min_trace_width_nm, four.min_trace_width_nm);
        }
        assert!(!ManufacturerProfile::for_layers("pcbway", 8).via_in_pad);
    }

    #[test]
    fn only_the_advanced_tier_offers_a_microvia() {
        let advanced = ManufacturerProfile::jlc_advanced();
        assert_eq!(advanced.microvia_drill_nm, 100_000);
        assert_eq!(advanced.microvia_diameter_nm, 250_000);
        // 0.25 mm land fits a 0.35 mm ball at 0.8 mm pitch; the plain 0.6 mm
        // plane via does not.
        assert!(advanced.microvia_diameter_nm < mm_to_nm(0.35));
        for profile in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::jlc_filled_via(),
            ManufacturerProfile::pcbway_standard(),
        ] {
            assert_eq!(profile.microvia_diameter_nm, 0, "{}", profile.name);
        }
    }

    /// The tier is quoted against a stackup, so the profile has to say which
    /// ones and every stock tier has to stay unconstrained.
    #[test]
    fn jlc_advanced_is_offered_on_multilayer_builds_through_32_layers() {
        let advanced = ManufacturerProfile::jlc_advanced();
        assert_eq!(
            advanced.supported_layers,
            (4..=32).step_by(2).collect::<Vec<_>>()
        );
        for layers in (4..=32).step_by(2) {
            assert!(advanced.supports_layers(layers));
        }
        assert!(
            !advanced.supports_layers(2),
            "the advanced multilayer process does not apply to 2-layer boards"
        );

        for stock in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::pcbway_standard(),
            ManufacturerProfile::oshpark_4layer(),
        ] {
            assert!(
                stock.supported_layers.is_empty() && stock.supports_layers(2),
                "{} is a baseline floor and does not depend on the stackup",
                stock.name
            );
        }
    }

    /// The HDI tier is the only one whose via fits a 0.4 mm pitch: a 0.1 mm
    /// drill plus a 0.075 mm ring each side is 0.25 mm, leaving 0.15 mm
    /// between adjacent vias at that pitch.
    #[test]
    fn jlc_hdi_uses_the_microvia_floor() {
        let hdi = ManufacturerProfile::jlc_hdi();
        assert_eq!(hdi.name, "jlc-hdi");
        assert_eq!(
            hdi.supported_layers,
            (4..=24).step_by(2).collect::<Vec<_>>()
        );
        assert!(hdi.supports_layers(4) && hdi.supports_layers(6) && hdi.supports_layers(24));
        assert!(!hdi.supports_layers(2));
        assert!(!hdi.supports_layers(26));
        assert!(hdi.via_in_pad);
        assert_eq!(hdi.min_trace_width_nm, mm_to_nm(0.1));
        assert_eq!(hdi.min_copper_clearance_nm, mm_to_nm(0.1));
        assert_eq!(hdi.min_drill_diameter_nm, mm_to_nm(0.1));
        assert_eq!(hdi.min_annular_ring_nm, mm_to_nm(0.075));
        assert_eq!(hdi.min_drill_to_copper_nm, mm_to_nm(0.15));
        assert_eq!(
            hdi.min_drill_diameter_nm + 2 * hdi.min_annular_ring_nm,
            mm_to_nm(0.25)
        );
    }

    #[test]
    fn from_name_resolves_the_hdi_tier() {
        let hdi = ManufacturerProfile::from_name("jlc-hdi");
        assert_eq!(hdi.name, "jlc-hdi");
        assert!(hdi.via_in_pad);
        assert_eq!(hdi.min_drill_diameter_nm, mm_to_nm(0.1));
    }

    /// Filled/capped via-in-pad is available on JLCPCB multilayer builds from
    /// four layers upward; a two-layer board must not receive that capability.
    #[test]
    fn jlc_filled_via_is_offered_on_multilayer_builds() {
        let filled = ManufacturerProfile::jlc_filled_via();
        assert_eq!(
            filled.supported_layers,
            (4..=32).step_by(2).collect::<Vec<_>>()
        );
        assert!(!filled.supports_layers(2));
        assert!(filled.supports_layers(4));
        assert!(filled.supports_layers(6));
        assert!(filled.supports_layers(8));
        assert!(filled.supports_layers(32));
        assert!(!filled.supports_layers(3));
        assert!(!filled.supports_layers(34));

        let standard = ManufacturerProfile::jlc_standard();
        let resolved = ManufacturerProfile::for_layers("jlc-filled-via", 2);
        assert_eq!(resolved.name, standard.name);
        assert!(!resolved.via_in_pad);
    }

    /// The direct DRC path must not grant a process the board cannot buy.
    ///
    /// `E-SYNTH-PROCESS-006` reports the mismatch, but it only fires through
    /// the validator. Every other consumer -- the exporter's rule file,
    /// `synth route`, `synth export-kicad`, the MCP signal-integrity tool --
    /// resolves the profile for itself, so the refusal has to live in
    /// resolution rather than in a rule they do not run.
    #[test]
    fn an_unsupported_stackup_resolves_to_the_conservative_floor() {
        let standard = ManufacturerProfile::jlc_standard();

        let refused = ManufacturerProfile::for_layers("jlc-advanced", 2);
        assert_eq!(
            refused.name, standard.name,
            "a 2-layer board cannot buy the advanced tier"
        );
        assert_eq!(
            refused.min_drill_diameter_nm,
            standard.min_drill_diameter_nm
        );
        assert!(
            !refused.via_in_pad,
            "nor the fill that tier is the only way to get"
        );

        for layers in [4_u32, 6, 8, 10, 32] {
            let granted = ManufacturerProfile::for_layers("jlc-advanced", layers);
            assert_eq!(granted.name, "jlc-advanced");
            assert_eq!(granted.min_drill_diameter_nm, mm_to_nm(0.2));
            assert!(granted.via_in_pad);
        }
    }

    /// A stock tier is the fabricator's baseline and resolves the same on any
    /// stackup, so this must not start downgrading boards that were building
    /// before the restriction existed.
    #[test]
    fn a_stock_tier_resolves_unchanged_on_every_stackup() {
        for name in [
            "jlcpcb",
            "jlc-standard",
            "pcbway",
            "oshpark",
            "unrecognised",
        ] {
            for layers in [2_u32, 4, 6] {
                // `jlcpcb` is intentionally a layer-aware alias: six-layer
                // builds resolve to the explicitly modelled filled-via
                // process, while its 2/4-layer baseline remains standard.
                // The multilayer behavior and its ordinary geometry floors
                // are asserted separately below.
                if matches!(name, "jlcpcb" | "jlc") && layers >= 6 {
                    let resolved = ManufacturerProfile::for_layers(name, layers);
                    let standard = ManufacturerProfile::from_name(name);
                    assert!(resolved.via_in_pad);
                    assert_eq!(
                        resolved.min_drill_diameter_nm,
                        standard.min_drill_diameter_nm
                    );
                    continue;
                }
                assert_eq!(
                    ManufacturerProfile::for_layers(name, layers).name,
                    ManufacturerProfile::from_name(name).name,
                    "{name} on {layers} layers"
                );
            }
        }
    }

    #[test]
    fn jlcpcb_multilayer_profile_includes_its_default_filled_via_process() {
        let two_layer = ManufacturerProfile::for_layers("jlcpcb", 2);
        let four_layer = ManufacturerProfile::for_layers("jlcpcb", 4);
        assert!(!two_layer.via_in_pad);
        assert!(!four_layer.via_in_pad, "4-layer VIP is an optional tier");

        for layers in [6, 8, 10, 32] {
            let profile = ManufacturerProfile::for_layers("jlcpcb", layers);
            assert_eq!(profile.name, "jlcpcb");
            assert!(profile.supports_layers(layers));
            assert!(profile.via_in_pad, "{layers}-layer JLCPCB boards use POFV");
            assert_eq!(profile.via_in_pad_drill_nm(), mm_to_nm(0.15));
            assert_eq!(profile.via_in_pad_min_land_nm(), Some(mm_to_nm(0.30)));
        }
    }

    #[test]
    fn jlc_advanced_moves_the_drill_track_and_clearance_floors() {
        let standard = ManufacturerProfile::jlc_standard();
        let advanced = ManufacturerProfile::jlc_advanced();

        // The one thing it buys, plus the fill those holes need because they
        // sit inside a pad.
        assert_eq!(advanced.min_drill_diameter_nm, mm_to_nm(0.2));
        assert!(advanced.via_in_pad);

        // JLCPCB quotes 3.5 mil (0.09 mm) track and space on multilayer
        // boards, the boards that take the 0.2 mm hole. The router necks a
        // pair down to the floor at a fine-pitch pad, so the floor is the
        // fab's own figure, not a rounded-up one.
        assert_eq!(advanced.min_trace_width_nm, mm_to_nm(0.09));
        assert!(advanced.min_trace_width_nm < standard.min_trace_width_nm);

        // Spacing is quoted with the track: 0.09 mm on a multilayer board.
        assert_eq!(advanced.min_copper_clearance_nm, mm_to_nm(0.09));

        // Everything else stays where the standard tier has it.
        assert!(advanced.min_copper_clearance_nm < standard.min_copper_clearance_nm);
        assert_eq!(
            advanced.min_copper_to_edge_nm,
            standard.min_copper_to_edge_nm
        );
        assert_eq!(advanced.min_annular_ring_nm, standard.min_annular_ring_nm);
        assert_eq!(
            advanced.min_drill_to_copper_nm,
            standard.min_drill_to_copper_nm
        );
    }

    #[test]
    fn the_esp32_module_paddle_vias_fit_both_jlc_tiers() {
        // Every KiCad ESP32-WROOM-32 variant drills twelve 0.2 mm holes in
        // the ground paddle, on 0.6 mm pads. The standard tier takes the 0.2 mm
        // drill its capabilities page prefers, so the paddle fits it too.
        let paddle_drill = mm_to_nm(0.2);
        let paddle_ring = mm_to_nm((0.6 - 0.2) / 2.0);

        for profile in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::jlc_advanced(),
        ] {
            assert!(
                paddle_drill >= profile.min_drill_diameter_nm,
                "{}",
                profile.name
            );
            assert!(
                paddle_ring >= profile.min_annular_ring_nm,
                "{}",
                profile.name
            );
        }
    }

    #[test]
    fn a_surcharged_tier_is_never_reached_by_a_loose_name() {
        // Exact names get their tier.
        assert_eq!(
            ManufacturerProfile::from_name("jlc-advanced").name,
            "jlc-advanced"
        );
        assert_eq!(
            ManufacturerProfile::from_name("JLC-Advanced").name,
            "jlc-advanced"
        );

        // A board writing the vendor loosely gets the conservative floor,
        // not the process it did not order.
        for loose in ["jlcpcb", "JLCPCB advanced", "jlc", "jlcpcb-advanced"] {
            let p = ManufacturerProfile::from_name(loose);
            assert_eq!(p.name, "jlc-standard", "{loose} should not buy a tier");
            assert!(!p.via_in_pad);
            assert_eq!(p.min_drill_diameter_nm, mm_to_nm(0.2));
        }
    }

    #[test]
    fn jlc_standard_constants_match_jlc_docs() {
        // JLCPCB's capabilities page, 1 oz copper, 1- and 2-layer rows.
        let p = ManufacturerProfile::jlc_standard();
        assert_eq!(p.min_trace_width_nm, mm_to_nm(0.10));
        assert_eq!(p.min_copper_clearance_nm, mm_to_nm(0.10));
        assert_eq!(p.min_copper_to_edge_nm, mm_to_nm(0.2));
        assert_eq!(p.min_drill_diameter_nm, mm_to_nm(0.2));
        // The smallest via without a surcharge: 0.2 mm hole, 0.45 mm pad.
        assert_eq!(p.min_annular_ring_nm, mm_to_nm(0.125));
        assert_eq!(p.min_via_diameter_nm(), mm_to_nm(0.45));
        assert_eq!(p.pth_annular_ring_nm(), mm_to_nm(0.18));
        assert_eq!(p.min_drill_to_copper_nm, mm_to_nm(0.2));
    }

    /// A multilayer board is quoted finer tracks and spacing and a thinner
    /// ring round a part's hole; a 2-layer board keeps the 2-layer rows.
    #[test]
    fn a_multilayer_jlc_board_takes_the_multilayer_rows() {
        for name in ["", "jlcpcb", "jlc-standard"] {
            let two = ManufacturerProfile::for_layers(name, 2);
            assert_eq!(two.min_trace_width_nm, mm_to_nm(0.10), "{name}");
            assert_eq!(two.min_copper_clearance_nm, mm_to_nm(0.10), "{name}");
            assert_eq!(two.pth_annular_ring_nm(), mm_to_nm(0.18), "{name}");
            for layers in [4, 6, 8] {
                let many = ManufacturerProfile::for_layers(name, layers);
                assert_eq!(many.min_trace_width_nm, mm_to_nm(0.09), "{name}");
                assert_eq!(many.min_copper_clearance_nm, mm_to_nm(0.09), "{name}");
                assert_eq!(many.pth_annular_ring_nm(), mm_to_nm(0.15), "{name}");
                // The via and its hole do not change with the layer count.
                assert_eq!(many.min_via_diameter_nm(), two.min_via_diameter_nm());
            }
        }
        // Another fabricator's figures are its own on any stackup.
        let pcbway = ManufacturerProfile::for_layers("pcbway", 4);
        assert_eq!(pcbway.min_copper_clearance_nm, mm_to_nm(0.15));
    }

    /// The minimum is what the fabricator builds; what Synth routes at where
    /// the design says nothing stays the everyday 5 mil, on any layer count.
    #[test]
    fn the_everyday_clearance_is_not_the_fabricators_minimum() {
        for layers in [2, 4] {
            let p = ManufacturerProfile::for_layers("", layers);
            assert_eq!(p.routing_clearance_nm(), mm_to_nm(0.127));
            assert_eq!(p.routing_trace_width_nm(), mm_to_nm(0.127));
            assert!(p.min_copper_clearance_nm < p.routing_clearance_nm());
        }
        // A profile with no everyday figure routes at its minimum.
        let pcbway = ManufacturerProfile::pcbway_standard();
        assert_eq!(
            pcbway.routing_clearance_nm(),
            pcbway.min_copper_clearance_nm
        );
    }

    #[test]
    fn toml_roundtrips_to_nanometres() {
        let text = r#"
name = "test"
min_trace_width_mm = 0.15
min_copper_clearance_mm = 0.2
min_copper_to_edge_mm = 0.5
min_drill_diameter_mm = 0.4
min_annular_ring_mm = 0.15
min_drill_to_copper_mm = 0.25
"#;
        let p = ManufacturerProfile::from_toml_str(text).expect("parse");
        assert_eq!(p.name, "test");
        assert_eq!(p.min_trace_width_nm, mm_to_nm(0.15));
        assert_eq!(p.min_copper_clearance_nm, mm_to_nm(0.2));
        assert_eq!(p.min_copper_to_edge_nm, mm_to_nm(0.5));
        assert_eq!(p.min_drill_diameter_nm, mm_to_nm(0.4));
        assert_eq!(p.min_annular_ring_nm, mm_to_nm(0.15));
        assert_eq!(p.min_drill_to_copper_nm, mm_to_nm(0.25));
    }

    /// A profile that offers two-sided assembly and is missing from
    /// `OFFERING_DOUBLE_SIDED_ASSEMBLY` fails here, and so does one listed that
    /// does not offer it.
    #[test]
    fn the_list_of_profiles_offering_double_sided_assembly_is_true() {
        for name in ManufacturerProfile::OFFERING_DOUBLE_SIDED_ASSEMBLY {
            assert!(
                ManufacturerProfile::from_name(name).double_sided_assembly,
                "{name}"
            );
        }
        for profile in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::pcbway_standard(),
            ManufacturerProfile::oshpark_4layer(),
            ManufacturerProfile::jlc_filled_via(),
            ManufacturerProfile::jlc_advanced(),
        ] {
            assert_eq!(
                profile.double_sided_assembly,
                ManufacturerProfile::OFFERING_DOUBLE_SIDED_ASSEMBLY
                    .contains(&profile.name.as_str()),
                "{}",
                profile.name
            );
        }
    }

    /// Via-in-pad is a paid process option, so no standard tier may
    /// grant it by default: a board that has not asked for it and a
    /// fab that has not sold it must both read as "no".
    /// Every name the list gives is a profile that really offers it, and no
    /// built-in profile that offers it is missing from the list.
    #[test]
    fn the_list_of_profiles_offering_via_in_pad_is_true() {
        for name in ManufacturerProfile::OFFERING_VIA_IN_PAD {
            assert!(ManufacturerProfile::from_name(name).via_in_pad, "{name}");
        }
        for profile in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::pcbway_standard(),
            ManufacturerProfile::oshpark_4layer(),
            ManufacturerProfile::jlc_filled_via(),
        ] {
            assert_eq!(
                profile.via_in_pad,
                ManufacturerProfile::OFFERING_VIA_IN_PAD.contains(&profile.name.as_str()),
                "{}",
                profile.name
            );
        }
    }

    /// JLCPCB's capability page gives 0.15 mm as the smallest via hole on a
    /// multilayer board. On `jlc-advanced` that is the hole of a filled and
    /// capped via-in-pad only: the ordinary via hole, and the land of the
    /// via-in-pad Synth places, stay where they were.
    #[test]
    fn jlc_advanced_gives_a_via_in_pad_a_finer_hole_than_an_ordinary_via() {
        let advanced = ManufacturerProfile::jlc_advanced();
        assert_eq!(advanced.via_in_pad_drill_nm(), mm_to_nm(0.15));
        assert_eq!(advanced.min_drill_diameter_nm, mm_to_nm(0.2));
        assert_eq!(advanced.via_in_pad_land_nm(), Some(mm_to_nm(0.35)));
        assert_eq!(advanced.via_in_pad_min_land_nm(), Some(mm_to_nm(0.30)));
        assert!(advanced.builds_via_in_pad(mm_to_nm(0.15), mm_to_nm(0.30)));
        assert!(advanced.builds_via_in_pad(mm_to_nm(0.2), mm_to_nm(0.35)));
        assert!(
            !advanced.builds_via_in_pad(mm_to_nm(0.1), mm_to_nm(0.25)),
            "finer than the process drills"
        );
        assert!(
            !advanced.builds_via_in_pad(mm_to_nm(0.15), mm_to_nm(0.25)),
            "less land than the hole plus the allowance"
        );
        assert!(
            !advanced.builds_via_in_pad(mm_to_nm(0.15), mm_to_nm(0.40)),
            "wider than a via-in-pad: an ordinary via"
        );
    }

    /// The filled-via and advanced tiers declare their via-in-pad geometry;
    /// ordinary tiers do not, and HDI declares a finer 0.1 mm drill.
    #[test]
    fn only_jlc_advanced_moves_the_via_in_pad_hole() {
        let filled = ManufacturerProfile::jlc_filled_via();
        assert_eq!(filled.via_in_pad_min_drill_nm, mm_to_nm(0.15));
        assert_eq!(filled.via_in_pad_drill_nm(), mm_to_nm(0.15));
        assert_eq!(filled.via_in_pad_land_nm(), Some(mm_to_nm(0.35)));
        assert_eq!(filled.via_in_pad_min_land_nm(), Some(mm_to_nm(0.30)));
        assert!(filled.builds_via_in_pad(mm_to_nm(0.15), mm_to_nm(0.30)));
        for profile in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::pcbway_standard(),
            ManufacturerProfile::oshpark_4layer(),
        ] {
            assert_eq!(profile.via_in_pad_min_drill_nm, 0, "{}", profile.name);
            assert_eq!(
                profile.via_in_pad_drill_nm(),
                profile.min_drill_diameter_nm,
                "{}",
                profile.name
            );
            assert_eq!(profile.via_in_pad_min_land_nm(), None, "{}", profile.name);
        }
        let hdi = ManufacturerProfile::jlc_hdi();
        assert_eq!(hdi.via_in_pad_drill_nm(), mm_to_nm(0.1));
    }

    /// A profile TOML states the via-in-pad hole in millimetres, and one that
    /// does not state it holds a via-in-pad to the ordinary hole.
    #[test]
    fn a_profile_toml_states_the_via_in_pad_hole_or_inherits_the_ordinary_one() {
        let base = "name = \"t\"\nmin_trace_width_mm = 0.1\nmin_copper_clearance_mm = 0.1\n\
                    min_copper_to_edge_mm = 0.3\nmin_drill_diameter_mm = 0.2\n\
                    min_annular_ring_mm = 0.13\nmin_drill_to_copper_mm = 0.2\n\
                    via_in_pad = true\nvia_in_pad_land_extra_mm = 0.15\n";
        let absent = ManufacturerProfile::from_toml_str(base).expect("parses");
        assert_eq!(absent.via_in_pad_min_drill_nm, 0);
        assert_eq!(absent.via_in_pad_drill_nm(), mm_to_nm(0.2));
        let stated =
            ManufacturerProfile::from_toml_str(&format!("{base}via_in_pad_min_drill_mm = 0.15\n"))
                .expect("parses");
        assert_eq!(stated.via_in_pad_drill_nm(), mm_to_nm(0.15));
        assert_eq!(stated.via_in_pad_land_nm(), Some(mm_to_nm(0.35)));
    }

    #[test]
    fn the_standard_tiers_do_not_offer_via_in_pad() {
        for profile in [
            ManufacturerProfile::jlc_standard(),
            ManufacturerProfile::pcbway_standard(),
            ManufacturerProfile::oshpark_4layer(),
        ] {
            assert!(
                !profile.via_in_pad,
                "{} must not offer via-in-pad",
                profile.name
            );
        }
    }

    /// Filling a via buys the capability and nothing else. If this
    /// tier ever drifts to a finer floor, a board could reach the
    /// geometry by asking for the fill, which is not what it paid
    /// for.
    #[test]
    fn the_filled_via_tier_offers_it_on_the_standard_floors() {
        let filled = ManufacturerProfile::jlc_filled_via();
        let standard = ManufacturerProfile::jlc_standard();

        assert!(filled.via_in_pad);
        assert_eq!(filled.min_trace_width_nm, standard.min_trace_width_nm);
        assert_eq!(
            filled.min_copper_clearance_nm,
            standard.min_copper_clearance_nm
        );
        assert_eq!(filled.min_copper_to_edge_nm, standard.min_copper_to_edge_nm);
        assert_eq!(filled.min_drill_diameter_nm, standard.min_drill_diameter_nm);
        assert_eq!(filled.min_annular_ring_nm, standard.min_annular_ring_nm);
        assert_eq!(
            filled.min_drill_to_copper_nm,
            standard.min_drill_to_copper_nm
        );
    }

    #[test]
    fn from_name_resolves_the_filled_via_tier() {
        assert!(ManufacturerProfile::from_name("jlc-filled-via").via_in_pad);
        assert!(!ManufacturerProfile::from_name("jlcpcb").via_in_pad);
    }

    /// The filled-via tier is matched exactly, not as a substring. A
    /// substring would hand the capability to any future profile whose name
    /// happened to contain the word — a process permission is not something
    /// to grant by accident of spelling.
    #[test]
    fn a_name_that_merely_contains_filled_is_not_the_filled_via_tier() {
        for name in [
            "jlc-unfilled-via",
            "acme-filled-resin",
            "filled",
            "JLC-FILLED-VIA-draft",
        ] {
            assert!(
                !ManufacturerProfile::from_name(name).via_in_pad,
                "`{name}` must not resolve to the filled-via tier"
            );
        }
        // Spelling the tier exactly still works, in any case.
        assert!(ManufacturerProfile::from_name("JLC-Filled-Via").via_in_pad);
    }

    /// The vendor tiers keep their loose match: a board writes a fabricator's
    /// name as prose and the floor is the same either way.
    #[test]
    fn a_vendor_tier_still_matches_loosely() {
        assert_eq!(
            ManufacturerProfile::from_name("PCBWay standard").min_trace_width_nm,
            ManufacturerProfile::pcbway_standard().min_trace_width_nm
        );
        assert_eq!(
            ManufacturerProfile::from_name("oshpark 4-layer").min_trace_width_nm,
            ManufacturerProfile::oshpark_4layer().min_trace_width_nm
        );
    }

    /// Every profile TOML written before the capability existed
    /// omits the key, and absence must read as "the process does
    /// not offer it" rather than as a parse failure.
    #[test]
    fn a_profile_toml_without_the_key_does_not_offer_via_in_pad() {
        let text = r#"
name = "legacy"
min_trace_width_mm = 0.15
min_copper_clearance_mm = 0.2
min_copper_to_edge_mm = 0.5
min_drill_diameter_mm = 0.4
min_annular_ring_mm = 0.15
min_drill_to_copper_mm = 0.25
"#;
        let p = ManufacturerProfile::from_toml_str(text).expect("parse");
        assert!(!p.via_in_pad);
    }

    /// A profile TOML that omits the DFM floors runs no DFM rule: another
    /// fab's figures are never inherited from JLCPCB.
    #[test]
    fn a_profile_toml_without_the_dfm_floors_runs_no_dfm_rule() {
        let text = r#"
name = "legacy"
min_trace_width_mm = 0.15
min_copper_clearance_mm = 0.2
min_copper_to_edge_mm = 0.5
min_drill_diameter_mm = 0.4
min_annular_ring_mm = 0.15
min_drill_to_copper_mm = 0.25
"#;
        let p = ManufacturerProfile::from_toml_str(text).expect("parse");
        assert_eq!(p.min_silk_to_pad_nm, 0);
        assert_eq!(p.min_silk_to_hole_nm, 0);
        assert_eq!(p.min_silk_width_nm, 0);
        assert_eq!(p.min_pad_to_pad_nm, 0);
        assert_eq!(p.pad_to_pad_danger_nm, 0);
        assert_eq!(p.min_pth_to_trace_nm, 0);
        assert_eq!(p.min_tht_to_smd_nm, 0);
        assert_eq!(p.min_solder_mask_opening_nm, 0);
        // The JLC built-ins set their figures explicitly.
        let jlc = ManufacturerProfile::jlc_standard();
        assert_eq!(jlc.min_silk_to_pad_nm, mm_to_nm(0.15));
        assert_eq!(jlc.min_pth_to_trace_nm, mm_to_nm(0.28));
        assert_eq!(jlc.min_tht_to_smd_nm, mm_to_nm(2.1));
        assert_eq!(jlc.min_solder_mask_opening_nm, mm_to_nm(0.1));
    }

    #[test]
    fn a_profile_toml_can_declare_the_capability() {
        let text = r#"
name = "house-fab"
min_trace_width_mm = 0.15
min_copper_clearance_mm = 0.2
min_copper_to_edge_mm = 0.5
min_drill_diameter_mm = 0.4
min_annular_ring_mm = 0.15
min_drill_to_copper_mm = 0.25
via_in_pad = true
"#;
        let p = ManufacturerProfile::from_toml_str(text).expect("parse");
        assert!(p.via_in_pad);
    }

    #[test]
    fn other_fabs_do_not_inherit_jlc_dfm_floors() {
        for p in [
            ManufacturerProfile::pcbway_standard(),
            ManufacturerProfile::oshpark_4layer(),
        ] {
            assert_eq!(p.min_silk_to_pad_nm, 0, "{}", p.name);
            assert_eq!(p.min_pad_to_pad_nm, 0, "{}", p.name);
            assert_eq!(p.min_tht_to_smd_nm, 0, "{}", p.name);
            assert_eq!(p.min_solder_mask_opening_nm, 0, "{}", p.name);
            // Plated hole to trace follows the fab's own drill-to-copper floor.
            assert_eq!(
                p.min_pth_to_trace_nm, p.min_drill_to_copper_nm,
                "{}",
                p.name
            );
        }
    }
}
