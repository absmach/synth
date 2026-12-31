// SPDX-License-Identifier: Apache-2.0

//! Deterministic DRC engine per plan §11.
//!
//! Phase 9. Validates a `(Board, Placement, Routing)` triple
//! against a `ManufacturerProfile` and returns a `DrcReport`
//! containing zero or more structured `Violation`s. Same
//! compiler-correctness discipline as earlier phases:
//!
//! - **Deterministic.** Same triple + profile → byte-identical
//!   report. No `HashMap` iteration in the hot path; integer-nm
//!   arithmetic only.
//! - **Independent of the router.** A DRC engine that shares
//!   state with the producer can't catch the producer's bugs.
//!   The DRC code path rebuilds every check from scratch
//!   against the IR shapes, using manufacturer-profile rules.
//! - **Machine-readable diagnostics.** Each violation carries a
//!   stable `E-SYNTH-DRC-*` code (slice 5 catalogue) and a
//!   polygon location so the browser preview can highlight the
//!   offending geometry exactly.
//!
//! ## Phased rollout
//!
//! - **Slice 1A — foundation (shipped).** Crate skeleton, the
//!   `DrcReport` / `Violation` / `ManufacturerProfile` IR, TOML
//!   profile loader, and three starter rules:
//!   `MinTraceWidth`, `MinCopperClearance`,
//!   `CopperToEdgeClearance`.
//! - **Slice 1B — via-aware rules (this slice).** Drill
//!   diameter (`E-SYNTH-DRC-004`), annular ring
//!   (`E-SYNTH-DRC-005`), drill-to-copper (`E-SYNTH-DRC-006`).
//!   These fire on `Routing::vias` and stay quiet on the
//!   current single-layer router output; they're wired so
//!   slice 2.x of routing can land vias against a profile-aware
//!   DRC engine.
//! - **Slice 1B.1 — copper-to-component clearance (shipped).**
//!   `E-SYNTH-DRC-007`: every segment must clear every
//!   component's courtyard and every foreign pad, checked via
//!   continuous rectangle geometry recomputed from `Board` +
//!   `Placement` — deliberately not sharing any
//!   router's grid, so a bug in that grid can't hide from both. Landed
//!   from a prior-art scan of pcbflow/cuflow, which verify
//!   clearance via an independent geometric method (polygon
//!   buffering) rather than trusting the same code path that
//!   produced the routes. See `geometry.rs`.
//! - **Slice 1C.** Solder-mask sliver and silkscreen overlap.
//! - **Slice 1D.** Courtyard overlap (depends on placement
//!   geometry, not routing).
//! - **Slice 2 — manufacturer profile catalog.** Seed TOMLs
//!   for JLC (already shipped in 1A), PCBWay, OSHPark.
//! - **Slice 3 — Gerber / drill / STEP export.** Wraps
//!   `kicad-cli pcb export gerbers` and `kicad-cli pcb export
//!   step` per §11.2 ("we do not write Gerbers by hand for V1").
//! - **Slice 4 — BOM enrichment.** Registry-keyed LCSC numbers,
//!   stock levels (cached), substitution suggestions.
//! - **Slice 5 — `E-SYNTH-DRC-*` diagnostic catalogue** with
//!   polygon location attribution and patch primitives.

#![forbid(unsafe_code)]
#![allow(clippy::cast_possible_wrap, clippy::similar_names)]

pub mod assembly;
mod board_balance;
pub mod channels;
pub mod copper;
pub mod dfm;
mod emc;
pub mod finished;
mod geometry;
pub mod kicad_cli;
pub mod pcb_read;
pub mod plane_split;
pub mod power_layout;
pub mod routing_habits;
mod rules;
mod signal_integrity;
pub mod thermal_relief;
pub mod voltage_clearance;
/// The IPC-2221 width a `current` needs. Re-exported so the exporter can size
/// a high-current net's trace for the router.
pub use signal_integrity::required_width_nm;
pub use signal_integrity::{
    MEDIUM_EDGE_WINDOW_NM, ground_net_names, is_ground_name, return_path_critical_net_names,
    return_path_medium_net_names,
};
pub use signal_integrity::{
    RETURN_VIA_CLEARANCE_NM, ReturnViaRole, return_via_dielectric_nm, return_via_roles,
    return_via_window_nm,
};
/// The widths a netclass's `impedance` target and declared `current` need,
/// shared by the exporter and `E-SYNTH-NETCLASS-002`.
pub use signal_integrity::{class_ampacity_width_nm, class_impedance_width_nm, current_width_nm};

use serde::{Deserialize, Serialize};
use synth_geometry::Point;
use synth_ir::{Board, NetId};
use synth_pcb::Routing;
use synth_place::Placement;

pub use rules::{
    DRC_STAGE, DrcCounts, NativeDrcOutcome, check_soldermask_sliver, replay, run_kicad_cli_drc,
};
/// Re-exported so a DRC caller can resolve and hand in a board's physical
/// stack without depending on `synth-geometry` directly.
pub use synth_geometry::StackupProfile;
pub use synth_geometry::profile::{
    ClearanceRow, Coating, LimitsSource, ManufacturerProfile, ProfileError, VoltageClearanceRules,
    ipc_2221b_table,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestedOverride {
    pub refdes: String,
    pub delta_x_mm: f64,
    pub delta_y_mm: f64,
    pub rotation_deg: u32,
}

/// The findings of a rule that reads the routed `.kicad_pcb`.
///
/// A DRC [`Violation`] carries no info level — an `E-` code blocks a release
/// and a `W-` code advises — so a rule that skipped part of the board cannot
/// say so through the violation list. The skipped cases are returned as
/// `notes` instead: the CLI prints them, and nothing reads them as a pass.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Findings {
    pub violations: Vec<Violation>,
    pub notes: Vec<String>,
}

/// One DRC violation. Carries the stable diagnostic code, a
/// human description, and a witness — either a point pair
/// (e.g., two trace segments too close) or a single coordinate
/// (e.g., trace outside copper-to-edge clearance).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Violation {
    /// Stable `E-SYNTH-DRC-*` code. Slice 5 promotes each to a
    /// full `Diagnostic` payload.
    pub code: String,
    /// Human-readable description.
    pub message: String,
    /// Geometric witness — a list of points the violation
    /// involves. UI tooling renders these as polygons /
    /// highlights / arrows.
    pub witness: Vec<Point>,
    /// Net(s) involved, if applicable.
    #[serde(default)]
    pub nets: Vec<NetId>,
    /// Component refdes(s) involved, if applicable.
    #[serde(default)]
    pub components: Vec<String>,
    /// Position witness in mm (x, y), if available.
    #[serde(default)]
    pub pos_mm: Option<(f64, f64)>,
    /// Suggested sidecar placement override to resolve this DRC violation.
    #[serde(default)]
    pub suggested_override: Option<SuggestedOverride>,
}

/// Full DRC report. Slice 1A keeps it flat; future slices may
/// add per-layer / per-net summary statistics for the browser
/// preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrcReport {
    pub violations: Vec<Violation>,
    /// Profile this report was produced against. Embedded so
    /// downstream consumers can verify they're comparing
    /// apples to apples.
    pub profile_name: String,
    /// The board's physical stack the report was evaluated against, when the
    /// caller supplied one ([`check_with_stackup`]). `None` from the plain
    /// [`check`]. The channel evidence is still present and records the
    /// missing physical profile as unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stackup: Option<StackupProfile>,
    /// Routed channel timing and geometry evidence, omitted when there are no
    /// channels or read-back plane findings. Estimates deliberately preserve
    /// unknown package, reference-plane and external analysis data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<channels::ChannelReport>,
}

impl Violation {
    /// True when this violation blocks a release.
    ///
    /// A [`Violation`] carries no severity field; the project's stable
    /// convention is that an `E-` code is an error and a `W-` code is a
    /// warning, so severity is read from the code. Advisory rules (edge
    /// coupling, say) emit `W-SYNTH-DRC-*` and never gate.
    #[must_use]
    pub fn is_blocking(&self) -> bool {
        self.code.starts_with("E-")
    }
}

impl DrcReport {
    /// True when no *blocking* violations were found.
    ///
    /// Warning-severity violations (`W-SYNTH-DRC-*`) are advisory and do not
    /// make a report unclean; callers that want the full list read
    /// [`DrcReport::violations`].
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.violations.iter().all(|v| !v.is_blocking())
    }

    /// Count of blocking violations.
    #[must_use]
    pub fn blocking_count(&self) -> usize {
        self.violations.iter().filter(|v| v.is_blocking()).count()
    }
}

/// Run every V1 DRC rule against the supplied artifacts.
///
/// Slice 1A wired three trace / clearance / edge rules; slice
/// 1B adds the via-aware trio. Subsequent slices wire the
/// remaining §11.3 set (mask sliver, silk overlap, courtyard).
#[must_use]
pub fn check(
    board: &Board,
    placement: &Placement,
    routing: &Routing,
    profile: &ManufacturerProfile,
) -> DrcReport {
    evaluate(board, placement, routing, profile, None)
}

/// [`check`], additionally recording the board's resolved physical stackup on
/// the report.
///
/// The stackup does not change which violations fire yet — the impedance,
/// crosstalk and ampacity rules that consume it land separately — but carrying
/// it here is what lets those rules resolve a trace against the real
/// dielectric geometry instead of a fixed default. Use
/// [`StackupProfile::for_board`] to obtain the argument, so a board that
/// declares no stackup still gets a standard profile rather than none.
#[must_use]
pub fn check_with_stackup(
    board: &Board,
    placement: &Placement,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: &StackupProfile,
) -> DrcReport {
    evaluate(board, placement, routing, profile, Some(stackup.clone()))
}

/// The routed signal/power-integrity rules: the ones `kicad-cli` DRC cannot
/// see. Impedance, crosstalk, differential skew, ampacity, return path, IR drop
/// and net length all read the copper the router produced.
///
/// Geometric clearance (min width, copper clearance, shorts, copper-to-edge)
/// is deliberately **not** here: the route validation runs `kicad-cli pcb drc`
/// on the same board, so repeating it would double-gate the same finding. This
/// is the set to run on a routed board whose clearance kicad-cli has already
/// judged.
#[must_use]
pub fn check_signal_integrity(
    board: &Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: Option<&StackupProfile>,
) -> Vec<Violation> {
    let mut violations = Vec::new();
    let estimated_stackup = stackup
        .cloned()
        .unwrap_or_else(|| StackupProfile::for_board(board));
    if let Some(stackup) =
        stackup.filter(|profile| profile.source == synth_geometry::StackupSource::Declared)
    {
        violations.extend(signal_integrity::check_controlled_impedance(
            board, routing, profile, stackup,
        ));
    }
    violations.extend(signal_integrity::check_edge_coupling(
        routing,
        profile,
        &estimated_stackup,
    ));
    violations.extend(signal_integrity::check_return_path_vias(
        board,
        routing,
        &estimated_stackup,
    ));
    violations.extend(signal_integrity::check_ir_drop(
        board,
        routing,
        profile,
        &estimated_stackup,
    ));
    violations.extend(signal_integrity::check_channel_stackup(
        board, routing, stackup,
    ));
    violations.extend(signal_integrity::check_diff_pair_skew(board, routing));
    violations.extend(signal_integrity::check_ampacity(
        board,
        routing,
        profile,
        Some(&estimated_stackup),
    ));
    violations.extend(signal_integrity::check_net_length(board, routing));
    violations.extend(signal_integrity::check_group_skew(board, routing));
    violations.extend(signal_integrity::check_layer_pins(board, routing));
    violations.extend(signal_integrity::check_via_current(board, routing));
    violations
}

/// A blocking finding that the routed board could not be read, so the
/// signal/power-integrity rules never ran.
///
/// A delivered board that is missing, unreadable or malformed must not look
/// clean. A gate that swallows the read error cannot tell "checked, nothing
/// found" from "never checked" — the exact failure the routed SI/PI pass
/// exists to prevent. Callers that read the routed copper back from disk emit
/// this in place of the (empty) rule output, so it flows through the same
/// blocking path as a real violation and downgrades the release manifest.
///
/// Code: `E-SYNTH-DRC-022`.
#[must_use]
pub fn unreadable_routed_board(path: &std::path::Path, error: &str) -> Violation {
    Violation {
        code: "E-SYNTH-DRC-022".to_string(),
        message: format!(
            "the routed board `{}` could not be read ({error}); signal/power integrity \
             was not checked",
            path.display()
        ),
        witness: Vec::new(),
        nets: Vec::new(),
        components: Vec::new(),
        pos_mm: None,
        suggested_override: None,
    }
}

fn evaluate(
    board: &Board,
    placement: &Placement,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: Option<StackupProfile>,
) -> DrcReport {
    let mut violations = Vec::new();
    violations.extend(rules::check_min_trace_width(board, routing, profile));
    violations.extend(rules::check_min_copper_clearance(board, routing, profile));
    violations.extend(rules::check_copper_to_edge(routing, placement, profile));
    violations.extend(rules::check_min_drill_diameter(
        board, placement, routing, profile,
    ));
    violations.extend(rules::check_min_annular_ring(
        board, placement, routing, profile,
    ));
    violations.extend(rules::check_min_drill_to_copper(routing, profile));
    violations.extend(rules::check_courtyard_overlap(board, placement));
    violations.extend(rules::check_connector_orientation(board, placement));
    violations.extend(rules::check_connector_depth(board, placement));
    violations.extend(rules::check_edge_mount(board, placement));
    violations.extend(rules::check_antenna_edge(board, placement));
    violations.extend(rules::check_silkscreen_overlap(board, placement));
    violations.extend(rules::check_soldermask_sliver(board, placement, profile));
    violations.extend(geometry::check_copper_to_component_clearance(
        board, placement, routing, profile,
    ));
    violations.extend(geometry::check_shorts(board, placement, routing));
    violations.extend(emc::check_emc_placement(board, placement));
    // Routed signal integrity (E-SYNTH-DRC-012 / 014). The impedance rule
    // needs a declared stackup; a default stack cannot establish fabrication
    // feasibility and is reported as a blocking channel-evidence gap.
    if let Some(stackup) = stackup.as_ref() {
        violations.extend(signal_integrity::check_controlled_impedance(
            board, routing, profile, stackup,
        ));
        violations.extend(signal_integrity::check_edge_coupling(
            routing, profile, stackup,
        ));
        violations.extend(signal_integrity::check_return_path_vias(
            board, routing, stackup,
        ));
        violations.extend(signal_integrity::check_ir_drop(
            board, routing, profile, stackup,
        ));
    }
    violations.extend(signal_integrity::check_channel_stackup(
        board,
        routing,
        stackup.as_ref(),
    ));
    violations.extend(signal_integrity::check_diff_pair_skew(board, routing));
    violations.extend(signal_integrity::check_net_length(board, routing));
    violations.extend(signal_integrity::check_group_skew(board, routing));
    violations.extend(signal_integrity::check_layer_pins(board, routing));
    violations.extend(signal_integrity::check_via_current(board, routing));
    violations.extend(signal_integrity::check_ampacity(
        board,
        routing,
        profile,
        stackup.as_ref(),
    ));
    let channel_report = channels::report(board, routing, stackup.as_ref(), &profile.name);
    let channel_report = (!channel_report.channels.is_empty()
        || !channel_report.reference_plane_findings.is_empty())
    .then_some(channel_report);
    DrcReport {
        violations,
        profile_name: profile.name.clone(),
        stackup,
        channels: channel_report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_geometry::mm_to_nm;
    use synth_ir::Board;

    /// A wire that carries a signal: neither ground nor a DC rail, which the
    /// return-path check leaves alone (a USB socket's VBUS is a rail even
    /// when it is not named).
    fn is_signal(board: &Board, net: &synth_ir::Net) -> bool {
        !super::signal_integrity::net_name_or_pin_is_ground(board, net)
            && !synth_ir::infer_power_domains(board)
                .get(net.id)
                .is_some_and(synth_ir::PowerDomainKind::is_rail)
    }

    fn board_from_source(source: &str) -> Board {
        let file = "ground.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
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

    /// A ground that its name does not give away, which is what a repair pass
    /// that sees only the board file must still recognise.
    #[test]
    fn a_net_on_ground_pins_is_ground_whatever_it_is_called() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                component U1: mcu "rp2350"
                component C1: capacitor "c_generic_0603" value "100nF"
                net "POWER_RETURN" { U1.gnd C1.p2 }
                net "SIGNAL" { U1.gp0 C1.p1 }
            }"#,
        );
        let ground = ground_net_names(&board);
        assert!(ground.iter().any(|n| n == "POWER_RETURN"), "{ground:?}");
        assert!(!ground.iter().any(|n| n == "SIGNAL"), "{ground:?}");
    }

    /// An unclassified net is critical. A generic GPIO pin is typed like any
    /// other output, so it proves nothing about the edge rate; the same pin
    /// can carry a fast SPI, USB or timer signal. Only a class that declares
    /// `edge_rate slow` may be downgraded to an advisory.
    #[test]
    fn an_unclassified_net_is_critical_for_a_return_via() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                component U1: mcu "rp2350"
                component X1: crystal "osc_smd_25mhz"
                component L1: inductor "l_generic_1210" value "10uH"
                component C1: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "CLK_OUT" { X1.out R1.p1 }
                net "SW_NODE" { L1.p1 C1.p1 }
                net "SLOW_GPIO" { U1.gp0 R1.p2 }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        assert!(critical.iter().any(|n| n == "CLK_OUT"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "SW_NODE"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "SLOW_GPIO"), "{critical:?}");
    }

    /// absmach/synth#280: a supply rail is DC, so its layer changes are not
    /// held to a return via; the signal beside it still is.
    #[test]
    fn a_supply_rail_is_not_held_to_a_return_via() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                component U1: mcu "rp2350"
                component U2: regulator "ams1117_5v"
                component C1: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "V5" { U2.vout U1.vdd C1.p1 }
                net "GND" { U2.gnd U1.gnd C1.p2 }
                net "SIGNAL" { U1.gp0 R1.p1 }
            }"#,
        );
        let stackup = StackupProfile::for_board(&board);
        let id = |name: &str| board.nets.iter().find(|n| n.name == name).unwrap().id;
        let roles = super::return_via_roles(&board);
        assert_eq!(roles[&id("V5")], super::ReturnViaRole::DcRail);
        assert_eq!(roles[&id("SIGNAL")], super::ReturnViaRole::Signal);
        let routing = Routing {
            vias: ["V5", "SIGNAL"]
                .into_iter()
                .map(|name| synth_pcb::Via {
                    net: id(name),
                    at: synth_geometry::Point::new(0, 0),
                    drill_nm: 300_000,
                    pad_diameter_nm: 600_000,
                })
                .collect(),
            ..Routing::default()
        };
        let warnings = super::signal_integrity::check_return_path_vias(&board, &routing, &stackup);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].nets, [id("SIGNAL")]);
        let critical = return_path_critical_net_names(&board);
        assert!(!critical.iter().any(|n| n == "V5"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "SIGNAL"), "{critical:?}");
    }

    /// A supply stays DC past the part that filters or protects it. The node a
    /// regulator switches does not become one by feeding an inductor.
    #[test]
    fn a_rail_behind_a_bead_or_a_fuse_is_still_a_supply() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                component U1: mcu "rp2350"
                component U2: regulator "ams1117_5v"
                component FB1: inductor "ferrite_bead_0603"
                component F1: fuse "polyfuse_1r5a"
                component C1: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "V5" { U2.vout FB1.p1 F1.p1 }
                net "VCCPLL" { FB1.p2 C1.p1 }
                net "FUSED" { F1.p2 R1.p2 }
                net "GND" { U2.gnd U1.gnd C1.p2 }
                net "SIGNAL" { U1.gp0 R1.p1 }
            }"#,
        );
        let roles = super::return_via_roles(&board);
        let role = |name: &str| roles[&board.nets.iter().find(|n| n.name == name).unwrap().id];
        for rail in ["V5", "VCCPLL", "FUSED"] {
            assert_eq!(role(rail), super::ReturnViaRole::DcRail, "{rail}");
        }
        assert_eq!(role("GND"), super::ReturnViaRole::Ground);
        // A resistor is no supply path.
        assert_eq!(role("SIGNAL"), super::ReturnViaRole::Signal);
    }

    /// The first capacitor of an input may sit past its filter. The input is
    /// a supply all the same, while an inductor on a net of no known voltage
    /// still marks the node a regulator switches.
    #[test]
    fn an_inductor_makes_a_switching_node_only_of_an_unknown_net() {
        let board = board_from_source(
            r#"board "input" { layers 2
                component L1: inductor "l_generic_0603"
                component L2: inductor "l_generic_0603"
                component C1: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "VBUS" { L1.p1 }
                net "V_FILTERED" { L1.p2 C1.p1 }
                net "SW_NODE" { L2.p1 R1.p1 }
                net "GND" { C1.p2 R1.p2 }
            }"#,
        );
        let roles = super::return_via_roles(&board);
        let role = |name: &str| roles[&board.nets.iter().find(|n| n.name == name).unwrap().id];
        assert_eq!(role("VBUS"), super::ReturnViaRole::DcRail);
        assert_eq!(role("V_FILTERED"), super::ReturnViaRole::DcRail);
        assert_eq!(role("SW_NODE"), super::ReturnViaRole::Signal);
    }

    /// The declaration the reviewer asked for: a class saying its nets change
    /// slowly is the one piece of evidence that allows an advisory. A fast
    /// class, and a net in no class, stay critical.
    #[test]
    fn a_net_class_declaring_a_slow_edge_is_the_only_downgrade() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                netclass "I2C" { edge_rate slow }
                netclass "SPI" { edge_rate fast }
                component U1: mcu "rp2350"
                component C1: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "I2C_SDA" class "I2C" { U1.gp0 C1.p1 }
                net "SPI_SCK" class "SPI" { U1.gp1 C1.p2 }
                net "UNCLASSIFIED" { U1.gp2 R1.p1 }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        assert!(!critical.iter().any(|n| n == "I2C_SDA"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "SPI_SCK"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "UNCLASSIFIED"), "{critical:?}");
    }

    /// A `slow` class cannot quiet a net whose own pins prove a fast edge:
    /// clock, differential, RF, analog, crystal and inductor nets stay
    /// critical however they are declared.
    #[test]
    fn a_slow_class_does_not_downgrade_a_fast_net() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                netclass "QUIET" { edge_rate slow }
                component U1: mcu "rp2350"
                component X1: crystal "osc_smd_25mhz"
                component Y1: crystal "xtal_generic"
                component L1: inductor "l_generic_1210" value "10uH"
                component J1: connector "micro_usb_b"
                component ANT1: antenna "ant_chip_2g4"
                component A1: opamp "mcp6022_dual"
                component C1: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "CLK_OUT" class "QUIET" { X1.out R1.p1 }
                net "USB_DP" class "QUIET" { J1.dp U1.gp1 }
                net "USB_DN" class "QUIET" { J1.dn U1.gp2 }
                net "RF_FEED" class "QUIET" { ANT1.feed C1.p1 }
                net "SENSE" class "QUIET" { A1.out_a R1.p2 }
                net "XIN" class "QUIET" { U1.xin Y1.p1 }
                net "SW_NODE" class "QUIET" { L1.p1 C1.p2 }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        for net in [
            "CLK_OUT", "USB_DP", "USB_DN", "RF_FEED", "SENSE", "XIN", "SW_NODE",
        ] {
            assert!(critical.iter().any(|n| n == net), "{net}: {critical:?}");
        }
    }

    /// The inductor marks the switching node, not the rail its output
    /// capacitors hold: a net on the inductor's filtered side, with a capacitor
    /// to ground and no switch pin, is a rail that a slow declaration may quiet,
    /// and the node the regulator switches stays critical.
    #[test]
    fn the_filtered_side_of_an_inductor_is_a_rail_and_the_switching_node_is_not() {
        let board = board_from_source(
            r#"board "buck" { layers 2
                netclass "QUIET" { edge_rate slow }
                component L1: inductor "l_generic_1210" value "10uH"
                component C1: capacitor "c_generic_0603" value "100nF"
                component C2: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "10k"
                net "SW_NODE" class "QUIET" { L1.p1 C2.p1 }
                net "BOOT" class "QUIET" { C2.p2 R1.p1 }
                net "VOUT" class "QUIET" { L1.p2 C1.p1 }
                net "GND" { C1.p2 R1.p2 }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        assert!(critical.iter().any(|n| n == "SW_NODE"), "{critical:?}");
        assert!(!critical.iter().any(|n| n == "VOUT"), "{critical:?}");
    }

    /// An inductor net with no capacitor to ground is not a filtered rail: it
    /// stays critical even under a slow declaration.
    #[test]
    fn an_inductor_net_with_no_capacitor_to_ground_stays_critical() {
        let board = board_from_source(
            r#"board "choke" { layers 2
                netclass "QUIET" { edge_rate slow }
                component L1: inductor "l_generic_1210" value "10uH"
                component R1: resistor "r_generic_0603" value "10k"
                net "CHOKE" class "QUIET" { L1.p1 R1.p1 }
                net "GND" { R1.p2 }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        assert!(critical.iter().any(|n| n == "CHOKE"), "{critical:?}");
    }

    /// A declared differential pair holds both legs critical even when the
    /// pins are typed plain and the class claims a slow edge.
    #[test]
    fn a_slow_class_does_not_downgrade_a_declared_diff_pair() {
        let board = board_from_source(
            r#"board "returns" { layers 2
                netclass "QUIET" { edge_rate slow }
                component U1: mcu "rp2350"
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
                net "PAIR_P" class "QUIET" { U1.gp0 R1.p1 }
                net "PAIR_N" class "QUIET" { U1.gp1 R2.p1 }
                diff_pair "PAIR_P" "PAIR_N" { impedance 90ohm }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        assert!(critical.iter().any(|n| n == "PAIR_P"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "PAIR_N"), "{critical:?}");
    }

    /// A bare crystal's terminals are passive and the RP2350's `xin` and `xout`
    /// are typed input and output, so no pin type marks the oscillator loop; the
    /// crystal on the net does.
    #[test]
    fn a_net_on_a_bare_crystals_terminal_is_critical_for_a_return_via() {
        let board = board_from_source(
            r#"board "xtal" { layers 2
                component U1: mcu "rp2350"
                component Y1: crystal "xtal_generic"
                component R1: resistor "r_generic_0603" value "10k"
                net "XIN" { U1.xin Y1.p1 }
                net "XOUT" { U1.xout Y1.p2 }
                net "SLOW_GPIO" { U1.gp0 R1.p1 }
            }"#,
        );
        let critical = return_path_critical_net_names(&board);
        assert!(critical.iter().any(|n| n == "XIN"), "{critical:?}");
        assert!(critical.iter().any(|n| n == "XOUT"), "{critical:?}");
        // Unclassified, so it blocks too: a plain pin does not prove a slow edge.
        assert!(critical.iter().any(|n| n == "SLOW_GPIO"), "{critical:?}");
    }

    fn load_board(path: &str) -> Board {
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
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        lowered.board.expect("board")
    }

    #[test]
    fn sensor_logger_drc_runs_and_produces_report() {
        // Slice 1A contract: the engine runs end-to-end and
        // produces a structured report against a real
        // (Board, Placement, Routing) triple.
        //
        // This used to rely on an incidental, router-quality-
        // dependent clearance gap (adjacent traces forced to 0 mm
        // separation on a tight grid) to prove the DRC engine
        // isn't a no-op. That's fragile: a router improvement
        // (e.g. wider pin-escape carving letting A* pick
        // better-spaced paths) can legitimately make a design
        // fully clean, which isn't a DRC-engine bug. So the
        // violation here is now injected deterministically —
        // same technique as `geometry::flags_trace_running_
        // through_a_component_courtyard` — independent of
        // whatever quality the router happens to produce.
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = synth_place::place(&board).expect("place");
        let mut routing = Routing::default();

        let comp = placement
            .components
            .first()
            .expect("at least one component");
        routing.segments.push(synth_pcb::Segment {
            net: NetId(999_999),
            layer: synth_geometry::Layer::Top,
            start: comp.center,
            end: synth_geometry::Point::new(
                comp.center.x_nm + synth_geometry::mm_to_nm(0.01),
                comp.center.y_nm,
            ),
            width_nm: synth_geometry::mm_to_nm(0.15),
        });

        let profile = ManufacturerProfile::jlc_standard();
        let report = check(&board, &placement, &routing, &profile);
        assert_eq!(report.profile_name, "jlc-standard");
        println!("UNROUTED NETS (count {}):", routing.unrouted_nets.len());
        for u in &routing.unrouted_nets {
            println!(
                "  Net {:?} ({}) from {:?} to {:?}",
                u.net, u.net_name, u.source_pad_nm, u.target_pad_nm
            );
        }
        println!("VIOLATIONS (count {}):", report.violations.len());
        for v in &report.violations {
            println!(
                "  {} {} at {:?} components: {:?}",
                v.code, v.message, v.pos_mm, v.components
            );
        }
        // The engine MUST surface the violation injected above;
        // that's the whole point of the independent check. A
        // clean report here would indicate the engine isn't
        // actually doing anything.
        assert!(
            !report.violations.is_empty(),
            "DRC engine should detect a trace routed through a component body"
        );
        for v in &report.violations {
            assert!(
                v.code.starts_with("E-SYNTH-DRC-"),
                "violation code {} must use the canonical prefix",
                v.code
            );
        }
    }

    #[test]
    fn report_is_deterministic() {
        let board = load_board("../../examples/sensor_logger/sensor_logger.synth");
        let placement = synth_place::place(&board).expect("place");
        let routing = Routing::default();
        let profile = ManufacturerProfile::jlc_standard();
        let a = check(&board, &placement, &routing, &profile);
        let b = check(&board, &placement, &routing, &profile);
        assert_eq!(a, b);
    }

    #[test]
    fn declared_stackup_resolves_and_a_declared_profile_preserves_violations() {
        let board = load_board("../../fixtures/designs/stackup_4layer.synth");
        let profile = StackupProfile::declared(&board).expect("declared stackup");
        assert_eq!(profile.copper_count(), 4);
        assert_eq!(profile.source, synth_geometry::StackupSource::Declared);

        let placement = synth_place::place(&board).expect("place");
        let routing = Routing::default();
        let fab = ManufacturerProfile::jlc_standard();
        let plain = check(&board, &placement, &routing, &fab);
        let with_stackup = check_with_stackup(&board, &placement, &routing, &fab, &profile);
        // Phase 1 threads the stackup through without changing which rules
        // fire, so the two reports can only differ in the recorded stackup.
        assert_eq!(plain.violations, with_stackup.violations);
        assert!(plain.stackup.is_none());
        assert_eq!(with_stackup.stackup.as_ref(), Some(&profile));
    }

    #[test]
    fn a_board_without_a_stackup_substitutes_a_standard_profile() {
        let board = load_board("../../examples/env_logger/env_logger.synth");
        assert!(
            StackupProfile::declared(&board).is_none(),
            "env_logger must not declare a stackup for this test to be meaningful"
        );
        let profile = StackupProfile::for_board(&board);
        assert_eq!(profile.source, synth_geometry::StackupSource::Default);
        assert_eq!(profile.copper_count(), board.layers as usize);
    }

    fn four_layer_stackup() -> synth_ir::Stackup {
        use synth_ir::{DielectricConstant, Length, StackupLayer};
        let span = synth_diagnostics::Span::new(0, 0);
        let copper = |t: f64| StackupLayer::Copper {
            thickness: Length::from_mm(t),
            source_span: span,
        };
        let dielectric = |t: f64, er: f64| StackupLayer::Insulator {
            thickness: Length::from_mm(t),
            er: DielectricConstant((er * 1_000_000.0) as i64),
            material: Some("FR4".to_string()),
            loss_tangent: None,
            source_span: span,
        };
        synth_ir::Stackup {
            layers: vec![
                copper(0.035),
                dielectric(0.2104, 4.4),
                copper(0.0152),
                dielectric(1.065, 4.6),
                copper(0.0152),
                dielectric(0.2104, 4.4),
                copper(0.035),
            ],
            source_span: span,
        }
    }

    fn board_with_controlled_pair() -> Board {
        let mut board =
            load_board("../../examples/placement_and_diff_pair/placement_and_diff_pair.synth");
        board.stackup = Some(four_layer_stackup());
        board
    }

    fn straight(net: NetId, width_nm: i64, y_nm: i64, len_nm: i64) -> synth_pcb::Segment {
        synth_pcb::Segment {
            net,
            layer: synth_geometry::Layer::Top,
            start: synth_geometry::Point::new(0, y_nm),
            end: synth_geometry::Point::new(len_nm, y_nm),
            width_nm,
        }
    }

    /// A 5 A rail between two resistors: the fixture for the ampacity neck
    /// cases, with the rail's net id.
    fn ampacity_rail() -> (Board, NetId) {
        let board = board_from_source(
            r#"board "pwr" { layers 2
                netclass "PWR" { current 5A }
                component R1: resistor "r_generic_0603" value "1k"
                component R2: resistor "r_generic_0603" value "1k"
                net "VBUS" class "PWR" { R1.p1 R2.p1 }
                net "GND" { R1.p2 R2.p2 }
            }"#,
        );
        let vbus = board
            .nets
            .iter()
            .find(|net| net.name == "VBUS")
            .expect("VBUS")
            .id;
        (board, vbus)
    }

    /// A horizontal top-layer segment at y = 15 mm, given in millimetres.
    fn run(net: NetId, from_mm: f64, to_mm: f64, width_mm: f64) -> synth_pcb::Segment {
        let mm = synth_geometry::mm_to_nm;
        synth_pcb::Segment {
            net,
            layer: synth_geometry::Layer::Top,
            start: synth_geometry::Point::new(mm(from_mm), mm(15.0)),
            end: synth_geometry::Point::new(mm(to_mm), mm(15.0)),
            width_nm: mm(width_mm),
        }
    }

    #[test]
    fn a_routed_width_matching_the_target_passes_and_a_wrong_one_blocks() {
        let board = board_with_controlled_pair();
        let stackup = StackupProfile::for_board(&board);
        let (positive, negative, _, _) = board.impedance_legs().next().expect("a controlled pair");

        // The width the stackup demands for 90 ohm on the outer layer, with
        // the manufacturer-minimum gap the rule falls back to.
        let pair = stackup
            .coupled_for_z0(
                synth_geometry::Layer::Top,
                90.0,
                synth_geometry::mm_to_nm(0.127),
                synth_geometry::mm_to_nm(0.127),
            )
            .expect("reachable target");
        let good_width = synth_geometry::mm_to_nm(pair.width_mm);

        let routed = |width_nm: i64| Routing {
            segments: vec![
                straight(positive.id, width_nm, 0, 4_000_000),
                straight(positive.id, width_nm, 400_000, 4_000_000),
                straight(negative.id, width_nm, 200_000, 4_000_000),
                straight(negative.id, width_nm, 600_000, 4_000_000),
            ],
            ..Routing::default()
        };
        let profile = ManufacturerProfile::jlc_standard();

        let clean = super::signal_integrity::check_controlled_impedance(
            &board,
            &routed(good_width),
            &profile,
            &stackup,
        );
        assert!(clean.is_empty(), "on-target width must pass: {clean:?}");

        let wrong = super::signal_integrity::check_controlled_impedance(
            &board,
            &routed(good_width / 3),
            &profile,
            &stackup,
        );
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert_eq!(wrong[0].code, "E-SYNTH-DRC-012");
    }

    #[test]
    fn controlled_channels_without_a_declared_stackup_block_with_endpoint_evidence() {
        let mut board = board_with_controlled_pair();
        board.stackup = None;
        let (positive, negative, _, _) = board.impedance_legs().next().expect("a controlled pair");
        let routing = Routing {
            segments: vec![
                straight(positive.id, 50_000, 0, 4_000_000),
                straight(negative.id, 50_000, 200_000, 4_000_000),
            ],
            ..Routing::default()
        };
        let report = check(
            &board,
            &synth_place::place(&board).expect("place"),
            &routing,
            &ManufacturerProfile::jlc_standard(),
        );
        assert!(report.stackup.is_none());
        let missing = report
            .violations
            .iter()
            .find(|v| v.code == "E-SYNTH-DRC-033")
            .expect("missing declared stackup blocks the controlled channel");
        assert!(missing.message.contains("endpoints ["), "{missing:?}");
        assert!(missing.message.contains("routed copper"), "{missing:?}");
    }

    #[test]
    fn a_pair_over_its_declared_skew_blocks() {
        let mut board = board_with_controlled_pair();
        board.diff_pairs[0].max_skew = Some(synth_ir::Length::from_mm(0.15));
        let (positive, negative, _, _) = board.impedance_legs().next().expect("a controlled pair");

        let routed = |positive_len: i64, negative_len: i64| Routing {
            segments: vec![
                straight(positive.id, 127_000, 0, positive_len),
                straight(negative.id, 127_000, 200_000, negative_len),
            ],
            ..Routing::default()
        };

        assert!(
            super::signal_integrity::check_diff_pair_skew(&board, &routed(5_000_000, 5_100_000))
                .is_empty(),
            "0.1 mm skew is within the 0.15 mm budget"
        );
        let over =
            super::signal_integrity::check_diff_pair_skew(&board, &routed(5_000_000, 5_400_000));
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, "E-SYNTH-DRC-014");
    }

    #[test]
    fn an_undersized_trace_on_a_declared_current_blocks() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.nets[0].netclass = Some("PWR".to_string());
        board.netclasses.push(synth_ir::NetClass {
            name: "PWR".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: Some(synth_ir::Current(1_000_000)),
            via_diameter: None,
            via_drill: None,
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
            source_span: synth_diagnostics::Span::new(0, 0),
        });
        let net = board.nets[0].id;
        let routed = |width_nm: i64| Routing {
            segments: vec![straight(net, width_nm, 0, 5_000_000)],
            ..Routing::default()
        };

        let profile = ManufacturerProfile::jlc_standard();
        let thin = super::signal_integrity::check_ampacity(
            &board,
            &routed(synth_geometry::mm_to_nm(0.2)),
            &profile,
            None,
        );
        assert_eq!(thin.len(), 1, "{thin:?}");
        assert_eq!(thin[0].code, "E-SYNTH-DRC-015");
        assert!(
            super::signal_integrity::check_ampacity(
                &board,
                &routed(synth_geometry::mm_to_nm(1.0)),
                &profile,
                None
            )
            .is_empty(),
            "1 mm carries 1 A comfortably"
        );
    }

    /// A 5 A rail routed 3 mm wide with a 2 mm-long 0.2 mm neck. The neck is
    /// where the current density sets the temperature rise, so the check must
    /// judge the narrowest run, not the width that carries most of the net's
    /// length. The 2.766 mm the neck falls short of is IPC-2221 for 5 A over
    /// 35 µm copper at a 10 °C rise.
    #[test]
    fn ampacity_judges_the_narrowest_run_not_the_longest() {
        let (board, vbus) = ampacity_rail();
        let profile = ManufacturerProfile::jlc_standard();

        let necked = Routing {
            segments: vec![run(vbus, 2.0, 20.0, 3.0), run(vbus, 20.0, 22.0, 0.2)],
            ..Routing::default()
        };
        let violations = check_signal_integrity(&board, &necked, &profile, None);
        assert_eq!(violations.len(), 1, "{violations:?}");
        let neck = &violations[0];
        assert_eq!(neck.code, "E-SYNTH-DRC-015");
        assert!(neck.message.contains("0.200 mm"), "{}", neck.message);
        assert!(neck.message.contains("2.766 mm"), "{}", neck.message);
        assert_eq!(neck.pos_mm, Some((20.0, 15.0)), "the neck, not the run");

        let uniform = Routing {
            segments: vec![run(vbus, 2.0, 22.0, 3.0)],
            ..Routing::default()
        };
        assert!(
            check_signal_integrity(&board, &uniform, &profile, None).is_empty(),
            "a uniform 3 mm run carries 5 A"
        );
    }

    /// Ampacity is a per-cross-section limit with no length allowance: a neck
    /// 0.2 mm long raises the temperature exactly as a 20 mm one does, so the
    /// rule judges every segment and reports the neck's length rather than
    /// excusing it.
    #[test]
    fn ampacity_has_no_neck_length_tolerance() {
        let (board, vbus) = ampacity_rail();
        let routing = Routing {
            segments: vec![
                run(vbus, 2.0, 20.0, 3.0),
                run(vbus, 20.0, 20.2, 0.2),
                run(vbus, 20.2, 22.0, 3.0),
            ],
            ..Routing::default()
        };
        let violations =
            check_signal_integrity(&board, &routing, &ManufacturerProfile::jlc_standard(), None);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].message.contains("over a 0.200 mm run"),
            "{}",
            violations[0].message
        );
    }

    /// A rail is judged by what its parts draw through it, without the design
    /// declaring a current; a plane carries its own.
    #[test]
    fn a_rail_is_as_wide_as_what_its_parts_draw_needs() {
        let source = r#"board "drawn" { layers 2
            component J1: connector "micro_usb_b"
            component U1: regulator "ams1117_3v3"
            component U2: mcu "stm32f103c8"
            component U3: mcu "stm32g030f6p6"
            net "+5V" { J1.vbus U1.vin }
            net "+3V3" { U1.vout U2.vdd U3.vdd }
            net "GND" { J1.gnd U1.gnd U2.vss U3.vss }
        }"#;
        let board = board_from_source(source);
        let rail = board
            .nets
            .iter()
            .find(|net| net.name == "+3V3")
            .expect("+3V3")
            .id;
        let routed = |width_nm: i64| Routing {
            segments: vec![straight(rail, width_nm, 0, 5_000_000)],
            ..Routing::default()
        };
        let profile = ManufacturerProfile::jlc_standard();
        let thin = super::signal_integrity::check_ampacity(
            &board,
            &routed(synth_geometry::mm_to_nm(0.03)),
            &profile,
            None,
        );
        assert_eq!(thin.len(), 1, "{thin:?}");
        assert_eq!(thin[0].code, "E-SYNTH-DRC-015");
        assert!(
            thin[0]
                .message
                .contains("carrying 0.25 A for U2 150 mA, U3 100 mA"),
            "{}",
            thin[0].message
        );
        assert!(
            super::signal_integrity::check_ampacity(
                &board,
                &routed(synth_geometry::mm_to_nm(0.25)),
                &profile,
                None
            )
            .is_empty(),
            "0.25 mm carries 250 mA"
        );

        let mut planed = board.clone();
        planed
            .nets
            .iter_mut()
            .find(|net| net.id == rail)
            .expect("rail")
            .netclass = Some("P".into());
        let mut plane = planed
            .netclasses
            .first()
            .cloned()
            .unwrap_or_else(|| synth_ir::NetClass {
                name: String::new(),
                trace_width: None,
                clearance: None,
                color: None,
                impedance: None,
                current: None,
                via_diameter: None,
                via_drill: None,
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
                source_span: synth_diagnostics::Span::new(0, 0),
            });
        plane.name = "P".into();
        plane.plane = true;
        planed.netclasses.push(plane);
        assert!(
            super::signal_integrity::check_ampacity(
                &planed,
                &routed(synth_geometry::mm_to_nm(0.03)),
                &profile,
                None
            )
            .is_empty(),
            "a plane carries the rail's current"
        );
    }

    #[test]
    fn a_single_ended_netclass_impedance_is_checked_against_the_route() {
        let mut board = board_with_controlled_pair();
        board.nets[0].netclass = Some("RF".to_string());
        board.netclasses.push(synth_ir::NetClass {
            name: "RF".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: Some(synth_ir::Impedance(50_000)),
            current: None,
            via_diameter: None,
            via_drill: None,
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
            source_span: synth_diagnostics::Span::new(0, 0),
        });
        let stackup = StackupProfile::for_board(&board);
        let net = board.nets[0].id;
        let good_width = stackup
            .width_for_z0(
                synth_geometry::Layer::Top,
                50.0,
                synth_geometry::mm_to_nm(0.127),
            )
            .expect("reachable")
            .0;
        let routed = |width_nm: i64| Routing {
            segments: vec![straight(net, width_nm, 0, 5_000_000)],
            ..Routing::default()
        };
        let profile = ManufacturerProfile::jlc_standard();

        assert!(
            super::signal_integrity::check_controlled_impedance(
                &board,
                &routed(good_width),
                &profile,
                &stackup
            )
            .is_empty(),
            "a routed width matching the class's 50 ohm target must pass"
        );
        let off = super::signal_integrity::check_controlled_impedance(
            &board,
            &routed(synth_geometry::mm_to_nm(0.05)),
            &profile,
            &stackup,
        );
        assert_eq!(off.len(), 1, "{off:?}");
        assert_eq!(off[0].code, "E-SYNTH-DRC-012");
    }

    #[test]
    fn a_long_close_parallel_run_warns_but_does_not_block() {
        let stackup = StackupProfile::default_for_layers(4);
        let near = Routing {
            segments: vec![
                straight(NetId(1), 50_000, 0, 5_000_000),
                straight(NetId(2), 50_000, 200_000, 5_000_000),
            ],
            ..Routing::default()
        };
        let warnings = super::signal_integrity::check_edge_coupling(
            &near,
            &ManufacturerProfile::jlc_standard(),
            &stackup,
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].code, "W-SYNTH-DRC-013");
        assert!(!warnings[0].is_blocking());

        // A warning-only report is clean for the release gate.
        let report = DrcReport {
            violations: warnings,
            profile_name: "test".to_string(),
            stackup: None,
            channels: None,
        };
        assert!(report.is_clean());
        assert_eq!(report.blocking_count(), 0);

        // Far enough apart to be outside a dielectric height: no warning.
        let far = Routing {
            segments: vec![
                straight(NetId(1), 50_000, 0, 5_000_000),
                straight(NetId(2), 50_000, 1_000_000, 5_000_000),
            ],
            ..Routing::default()
        };
        assert!(
            super::signal_integrity::check_edge_coupling(
                &far,
                &ManufacturerProfile::jlc_standard(),
                &stackup
            )
            .is_empty()
        );
    }

    #[test]
    fn crosstalk_highlights_only_the_overlap_regardless_of_segment_order() {
        use synth_geometry::Point;

        let stackup = StackupProfile::default_for_layers(2);
        let profile = ManufacturerProfile::jlc_standard();
        for vertical in [false, true] {
            let at = |along, across| {
                if vertical {
                    Point::new(across, along)
                } else {
                    Point::new(along, across)
                }
            };
            let mut a = straight(NetId(10), 250_000, 0, 0);
            a.start = at(39_685_000, 35_975_000);
            a.end = at(17_576_532, 35_975_000);
            let mut b = straight(NetId(12), 250_000, 0, 0);
            b.start = at(16_795_000, 37_400_000);
            b.end = at(36_575_000, 37_400_000);
            for segments in [vec![b, a], vec![a, b]] {
                let routing = Routing {
                    segments,
                    ..Routing::default()
                };
                let warnings =
                    super::signal_integrity::check_edge_coupling(&routing, &profile, &stackup);
                assert_eq!(warnings.len(), 1);
                let warning = &warnings[0];
                assert_eq!(warning.nets, [NetId(10), NetId(12)]);
                assert!(
                    warning.message.contains("19.0 mm") && warning.message.contains("1.175 mm")
                );
                let start = at(17_576_532, 35_975_000);
                assert_eq!(warning.witness, [start, at(36_575_000, 35_975_000)]);
                assert_eq!(
                    warning.pos_mm,
                    Some((
                        synth_geometry::nm_to_mm(start.x_nm),
                        synth_geometry::nm_to_mm(start.y_nm)
                    ))
                );
            }
        }
    }

    #[test]
    fn iot_sensor_board_drc() {
        let board = load_board("../../fixtures/designs/iot_sensor_board.synth");
        let placement = synth_place::place(&board).expect("place");
        let routing = Routing::default();
        let profile = ManufacturerProfile::jlc_standard();
        let report = check(&board, &placement, &routing, &profile);
        for v in &report.violations {
            eprintln!("IOT DRC VIOLATION: {} {}", v.code, v.message);
        }
        // The placer leaves the antenna matching resistor far from the balun its
        // hard `near:` hint names. A placer fault, pinned until it is fixed.
        let found: Vec<_> = report
            .violations
            .iter()
            .map(|v| (v.code.as_str(), v.components.join(" ")))
            .collect();
        assert_eq!(
            found,
            [("W-SYNTH-DRC-038", "R6 BAL1".to_string())],
            "{:?}",
            report.violations
        );
    }

    #[test]
    fn outline_check_uses_the_rotated_footprint_extents() {
        let board = load_board("../../fixtures/designs/iot_sensor_board.synth");
        let usb = board
            .components
            .iter()
            .find(|component| component.refdes == "J1")
            .expect("USB-C component");
        let placed = |rotation| synth_place::Placement {
            board_outline: synth_geometry::Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(20_000_000, 20_000_000),
            ),
            components: vec![synth_place::ComponentPlacement {
                id: usb.id,
                center: synth_geometry::Point::new(4_000_000, 10_000_000),
                rotation,
                layer: synth_geometry::Layer::Top,
            }],
        };
        assert_eq!(
            rules::check_silkscreen_overlap(&board, &placed(synth_geometry::Rotation::Zero)).len(),
            1
        );
        assert!(
            rules::check_silkscreen_overlap(&board, &placed(synth_geometry::Rotation::Ninety))
                .is_empty()
        );
    }

    #[test]
    fn env_logger_drc() {
        let board = load_board("../../examples/env_logger/env_logger.synth");
        let placement = synth_place::place(&board).expect("place");
        let routing = Routing::default();
        let profile = ManufacturerProfile::jlc_standard();
        let report = check(&board, &placement, &routing, &profile);
        for v in &report.violations {
            eprintln!("ENV DRC VIOLATION: {} {}", v.code, v.message);
        }
        assert!(
            report.violations.is_empty(),
            "env_logger must pass Synth DRC with 0 violations, found: {:?}",
            report.violations
        );
    }

    #[test]
    fn a_signal_via_needs_a_nearby_ground_return_via() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.stackup = Some(four_layer_stackup());
        let stackup = StackupProfile::for_board(&board);
        let ground = board
            .nets
            .iter()
            .find(|net| super::signal_integrity::net_name_or_pin_is_ground(&board, net))
            .expect("env_logger must have a ground net")
            .id;
        let signal = board
            .nets
            .iter()
            .find(|net| is_signal(&board, net))
            .expect("env_logger must have a signal net")
            .id;

        let via = |net: NetId, x: i64, y: i64| synth_pcb::Via {
            net,
            at: synth_geometry::Point::new(x, y),
            drill_nm: 300_000,
            pad_diameter_nm: 600_000,
        };

        // A signal via with no ground via anywhere near it.
        let lonely = Routing {
            vias: vec![via(signal, 0, 0)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_return_path_vias(&board, &lonely, &stackup);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "W-SYNTH-DRC-016");
        assert!(!flagged[0].is_blocking());

        // A ground return via within the stackup's thickest dielectric.
        let returned = Routing {
            vias: vec![via(signal, 0, 0), via(ground, 500_000, 0)],
            ..Routing::default()
        };
        assert!(
            super::signal_integrity::check_return_path_vias(&board, &returned, &stackup).is_empty()
        );
    }

    /// A net whose class declares `edge_rate medium` still needs a return via, but
    /// looks for it within a fraction of the wavelength at its edge's knee and not
    /// one dielectric height; a fast or undeclared net keeps the dielectric window.
    #[test]
    fn a_medium_edge_net_looks_for_its_return_via_in_a_wider_window() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.stackup = Some(four_layer_stackup());
        let stackup = StackupProfile::for_board(&board);
        let ground = board
            .nets
            .iter()
            .find(|net| super::signal_integrity::net_name_or_pin_is_ground(&board, net))
            .expect("env_logger must have a ground net")
            .id;
        let signal = board
            .nets
            .iter()
            .find(|net| is_signal(&board, net))
            .expect("env_logger must have a signal net")
            .id;
        let class = |edge_rate| synth_ir::NetClass {
            name: "SDRAM".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            via_diameter: None,
            via_drill: None,
            max_length: None,
            max_skew: None,
            edge_rate,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        };
        let via = |net: NetId, x: i64| synth_pcb::Via {
            net,
            at: synth_geometry::Point::new(x, 0),
            drill_nm: 200_000,
            pad_diameter_nm: 600_000,
        };
        // A ground via 3 mm away: outside a dielectric window, inside a medium one.
        let routing = Routing {
            vias: vec![via(signal, 0), via(ground, 3_000_000)],
            ..Routing::default()
        };
        let signal_index = board.nets.iter().position(|n| n.id == signal).unwrap();
        board.nets[signal_index].netclass = Some("SDRAM".to_string());
        board.netclasses = vec![class(Some(synth_ir::EdgeRate::Fast))];
        assert_eq!(
            super::signal_integrity::check_return_path_vias(&board, &routing, &stackup).len(),
            1,
            "a fast net keeps the dielectric window"
        );
        board.netclasses = vec![class(Some(synth_ir::EdgeRate::Medium))];
        assert!(
            super::signal_integrity::check_return_path_vias(&board, &routing, &stackup).is_empty(),
            "a medium net accepts a return via 3 mm away"
        );
        assert!(
            synth_drc_critical(&board).contains(&board.nets[signal_index].name),
            "a medium net still needs a return via"
        );
        // Beyond the medium window it is flagged again.
        let far = Routing {
            vias: vec![via(signal, 0), via(ground, 7_000_000)],
            ..Routing::default()
        };
        assert_eq!(
            super::signal_integrity::check_return_path_vias(&board, &far, &stackup).len(),
            1
        );
    }

    /// A differential pair is inferred fast, so a class's `edge_rate medium` used
    /// to be ignored on its legs. A class that declares `medium` answers for its
    /// pair's edge: the legs keep their return via and look for it in the medium
    /// window; a pair on any other class keeps the dielectric window.
    #[test]
    fn a_diff_pair_on_a_medium_class_looks_for_its_return_via_in_the_wider_window() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.stackup = Some(four_layer_stackup());
        let stackup = StackupProfile::for_board(&board);
        let ground = board
            .nets
            .iter()
            .find(|net| super::signal_integrity::net_name_or_pin_is_ground(&board, net))
            .expect("env_logger must have a ground net")
            .id;
        let signals: Vec<usize> = board
            .nets
            .iter()
            .enumerate()
            .filter(|(_, net)| is_signal(&board, net))
            .map(|(index, _)| index)
            .take(2)
            .collect();
        let (positive, negative) = (signals[0], signals[1]);
        let (positive_id, negative_id) = (board.nets[positive].id, board.nets[negative].id);
        board.nets[positive].netclass = Some("TMDS".to_string());
        board.nets[negative].netclass = Some("TMDS".to_string());
        board.diff_pairs = vec![synth_ir::DiffPair {
            positive: board.nets[positive].name.clone(),
            negative: board.nets[negative].name.clone(),
            positive_net: Some(positive_id),
            negative_net: Some(negative_id),
            impedance: None,
            max_skew: None,
            couple: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        }];
        let class = |edge_rate| synth_ir::NetClass {
            name: "TMDS".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            via_diameter: None,
            via_drill: None,
            max_length: None,
            max_skew: None,
            edge_rate,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        };
        let via = |net: NetId, x: i64| synth_pcb::Via {
            net,
            at: synth_geometry::Point::new(x, 0),
            drill_nm: 200_000,
            pad_diameter_nm: 600_000,
        };
        // A ground via 3 mm away: outside a dielectric window, inside a medium one.
        let routing = Routing {
            vias: vec![via(positive_id, 0), via(ground, 3_000_000)],
            ..Routing::default()
        };
        board.netclasses = vec![class(None)];
        assert_eq!(
            super::signal_integrity::check_return_path_vias(&board, &routing, &stackup).len(),
            1,
            "a pair on a class with no declared edge keeps the dielectric window"
        );
        board.netclasses = vec![class(Some(synth_ir::EdgeRate::Medium))];
        assert!(
            super::signal_integrity::check_return_path_vias(&board, &routing, &stackup).is_empty(),
            "a pair on a medium class accepts a return via 3 mm away"
        );
        assert!(
            synth_drc_critical(&board).contains(&board.nets[positive].name),
            "a medium pair leg still needs a return via"
        );
    }

    /// A differential pin on a net does not by itself prove a fast edge once the
    /// net's class declares `edge_rate medium`.
    #[test]
    fn a_medium_class_answers_for_a_differential_pin() {
        use synth_registry::ElectricalType;
        let mut board =
            load_board("../../examples/placement_and_diff_pair/placement_and_diff_pair.synth");
        board.diff_pairs.clear();
        let pin_type = |board: &Board, net: &synth_ir::Net, wanted: &[ElectricalType]| {
            net.endpoints.iter().any(|endpoint| {
                board
                    .component(endpoint.component)
                    .and_then(|component| component.part.as_ref())
                    .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
                    .is_some_and(|pin| wanted.contains(&pin.electrical_type))
            })
        };
        let differential = [
            ElectricalType::DifferentialPositive,
            ElectricalType::DifferentialNegative,
        ];
        let index = board
            .nets
            .iter()
            .position(|net| {
                pin_type(&board, net, &differential)
                    && !pin_type(
                        &board,
                        net,
                        &[
                            ElectricalType::Clock,
                            ElectricalType::Rf,
                            ElectricalType::Analog,
                        ],
                    )
            })
            .expect("the fixture has a net with a differential pin");
        let name = board.nets[index].name.clone();
        board.nets[index].netclass = Some("TMDS".to_string());
        let class = |edge_rate| synth_ir::NetClass {
            name: "TMDS".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            via_diameter: None,
            via_drill: None,
            max_length: None,
            max_skew: None,
            edge_rate,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        };
        board.netclasses = vec![class(None)];
        assert!(
            !super::return_path_medium_net_names(&board).contains(&name),
            "a differential pin with no declared edge stays fast"
        );
        board.netclasses = vec![class(Some(synth_ir::EdgeRate::Medium))];
        assert!(
            super::return_path_medium_net_names(&board).contains(&name),
            "a medium class answers for a differential pin"
        );
    }

    fn synth_drc_critical(board: &Board) -> Vec<String> {
        super::signal_integrity::return_path_critical_net_names(board)
    }

    #[test]
    fn the_return_via_window_is_never_narrower_than_a_via_beside_a_via() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.stackup = Some(four_layer_stackup());
        let stackup = StackupProfile::for_board(&board);
        let ground = board
            .nets
            .iter()
            .find(|net| super::signal_integrity::net_name_or_pin_is_ground(&board, net))
            .expect("env_logger must have a ground net")
            .id;
        let signal = board
            .nets
            .iter()
            .find(|net| is_signal(&board, net))
            .expect("env_logger must have a signal net")
            .id;
        let via = |net: NetId, x: i64| synth_pcb::Via {
            net,
            at: synth_geometry::Point::new(x, 0),
            drill_nm: 200_000,
            pad_diameter_nm: 600_000,
        };
        // The stackup's thickest dielectric is 0.64 mm, and a 0.6 mm via with
        // 0.2 mm of clearance cannot sit nearer than 0.8 mm to another: a
        // ground via at 0.75 mm is as close as the process allows only if the
        // window reaches it, and 0.9 mm is outside.
        assert_eq!(
            super::signal_integrity::return_via_window_nm(640_000, 600_000),
            800_000
        );
        let at = |x: i64| Routing {
            vias: vec![via(signal, 0), via(ground, x)],
            ..Routing::default()
        };
        assert!(
            super::signal_integrity::check_return_path_vias(&board, &at(790_000), &stackup)
                .is_empty()
        );
        assert_eq!(
            super::signal_integrity::check_return_path_vias(&board, &at(900_000), &stackup).len(),
            1
        );
        // A thick dielectric keeps its own, larger window.
        assert_eq!(
            super::signal_integrity::return_via_window_nm(1_530_000, 600_000),
            1_530_000
        );
    }

    #[test]
    fn a_rail_dropping_more_than_the_budget_is_warned() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.stackup = Some(four_layer_stackup());
        board.nets[0].netclass = Some("PWR".to_string());
        board.netclasses.push(synth_ir::NetClass {
            name: "PWR".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: Some(synth_ir::Current(1_000_000)),
            plane: false,
            plane_layers: Vec::new(),
            via_diameter: None,
            via_drill: None,
            max_length: None,
            max_skew: None,
            edge_rate: None,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        });
        let stackup = StackupProfile::for_board(&board);
        let net = board.nets[0].id;

        // 100 mm of 0.2 mm track carrying 1 A drops a few hundred mV.
        let long = Routing {
            segments: vec![straight(net, 200_000, 0, 100_000_000)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_ir_drop(
            &board,
            &long,
            &ManufacturerProfile::jlc_standard(),
            &stackup,
        );
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "W-SYNTH-DRC-017");
        assert!(!flagged[0].is_blocking());

        // 5 mm of 1 mm track drops a few mV.
        let short = Routing {
            segments: vec![straight(net, 1_000_000, 0, 5_000_000)],
            ..Routing::default()
        };
        assert!(
            super::signal_integrity::check_ir_drop(
                &board,
                &short,
                &ManufacturerProfile::jlc_standard(),
                &stackup
            )
            .is_empty()
        );

        // A 45-degree diagonal on the same copper: 12 mm by 12 mm is 16.97 mm
        // of track (about 41 mV, within budget). Manhattan distance — abs(dx) +
        // abs(dy) = 24 mm, about 58 mV — would falsely warn.
        let diagonal = Routing {
            segments: vec![synth_pcb::Segment {
                net,
                layer: synth_geometry::Layer::Top,
                start: synth_geometry::Point::new(0, 0),
                end: synth_geometry::Point::new(12_000_000, 12_000_000),
                width_nm: 200_000,
            }],
            ..Routing::default()
        };
        assert!(
            super::signal_integrity::check_ir_drop(
                &board,
                &diagonal,
                &ManufacturerProfile::jlc_standard(),
                &stackup
            )
            .is_empty()
        );
    }

    #[test]
    fn a_net_longer_than_its_class_allows_is_flagged() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.nets[0].netclass = Some("LEN".to_string());
        board.netclasses.push(synth_ir::NetClass {
            name: "LEN".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            via_diameter: None,
            via_drill: None,
            max_length: Some(synth_ir::Length::from_mm(10.0)),
            max_skew: None,
            edge_rate: None,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        });
        let net = board.nets[0].id;
        let long = Routing {
            segments: vec![straight(net, 127_000, 0, 50_000_000)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_net_length(&board, &long);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "E-SYNTH-DRC-018");
        let short = Routing {
            segments: vec![straight(net, 127_000, 0, 5_000_000)],
            ..Routing::default()
        };
        assert!(super::signal_integrity::check_net_length(&board, &short).is_empty());
    }

    fn bus_class(name: &str) -> synth_ir::NetClass {
        synth_ir::NetClass {
            name: name.to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            max_length: None,
            max_skew: Some(synth_ir::Length::from_mm(1.0)),
            edge_rate: None,
            via_diameter: None,
            via_drill: None,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        }
    }

    #[test]
    fn a_matched_bus_with_too_much_skew_is_flagged() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.netclasses.push(bus_class("BUS"));
        board.nets[0].netclass = Some("BUS".to_string());
        board.nets[1].netclass = Some("BUS".to_string());
        let routing = Routing {
            segments: vec![
                straight(board.nets[0].id, 127_000, 0, 10_000_000),
                straight(board.nets[1].id, 127_000, 1_000_000, 20_000_000),
            ],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_group_skew(&board, &routing);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "E-SYNTH-DRC-019");
        let matched = Routing {
            segments: vec![
                straight(board.nets[0].id, 127_000, 0, 10_000_000),
                straight(board.nets[1].id, 127_000, 1_000_000, 10_500_000),
            ],
            ..Routing::default()
        };
        assert!(super::signal_integrity::check_group_skew(&board, &matched).is_empty());
    }

    #[test]
    fn a_net_routed_off_its_pinned_layers_blocks() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        let mut class = bus_class("ETH");
        class.max_skew = None;
        class.layers = vec!["F.Cu".to_string()];
        board.netclasses.push(class);
        board.nets[0].netclass = Some("ETH".to_string());
        let net = board.nets[0].id;

        let mut inner = straight(net, 127_000, 0, 10_000_000);
        inner.layer = synth_geometry::Layer::Inner1;
        let off = Routing {
            segments: vec![straight(net, 127_000, 0, 5_000_000), inner],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_layer_pins(&board, &off);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "E-SYNTH-DRC-023");
        assert!(flagged[0].is_blocking());
        assert!(
            flagged[0].message.contains("In1.Cu"),
            "{}",
            flagged[0].message
        );

        let on = Routing {
            segments: vec![straight(net, 127_000, 0, 10_000_000)],
            ..Routing::default()
        };
        assert!(super::signal_integrity::check_layer_pins(&board, &on).is_empty());
    }

    fn through_via(net: NetId) -> synth_pcb::Via {
        synth_pcb::Via {
            net,
            at: synth_geometry::Point::new(5_000_000, 0),
            drill_nm: 300_000,
            pad_diameter_nm: 600_000,
        }
    }

    /// A board whose first net is in class `ETH`, pinned to `layers`.
    fn pinned_board(layers: &[&str]) -> (synth_ir::Board, NetId) {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        let mut class = bus_class("ETH");
        class.max_skew = None;
        class.layers = layers.iter().map(|l| (*l).to_string()).collect();
        board.netclasses.push(class);
        board.nets[0].netclass = Some("ETH".to_string());
        let net = board.nets[0].id;
        (board, net)
    }

    #[test]
    fn a_via_on_a_single_layer_class_blocks() {
        let (board, net) = pinned_board(&["F.Cu"]);
        // Every segment on F.Cu, so only the via is wrong.
        let routing = Routing {
            segments: vec![straight(net, 127_000, 0, 10_000_000)],
            vias: vec![through_via(net)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_layer_pins(&board, &routing);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "E-SYNTH-DRC-023");
        assert!(flagged[0].is_blocking());
        assert!(flagged[0].message.contains("via"), "{}", flagged[0].message);
    }

    #[test]
    fn a_via_between_the_two_allowed_layers_passes() {
        let (board, net) = pinned_board(&["F.Cu", "B.Cu"]);
        let mut bottom = straight(net, 127_000, 0, 10_000_000);
        bottom.layer = synth_geometry::Layer::Bottom;
        let routing = Routing {
            segments: vec![straight(net, 127_000, 0, 5_000_000), bottom],
            vias: vec![through_via(net)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_layer_pins(&board, &routing);
        assert!(flagged.is_empty(), "{flagged:?}");
    }

    #[test]
    fn an_off_layer_segment_on_a_two_layer_class_still_blocks() {
        let (board, net) = pinned_board(&["F.Cu", "B.Cu"]);
        let mut inner = straight(net, 127_000, 0, 10_000_000);
        inner.layer = synth_geometry::Layer::Inner2;
        let routing = Routing {
            segments: vec![straight(net, 127_000, 0, 5_000_000), inner],
            vias: vec![through_via(net)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_layer_pins(&board, &routing);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert!(
            flagged[0].message.contains("In2.Cu"),
            "{}",
            flagged[0].message
        );
    }

    #[test]
    fn too_much_current_per_via_is_flagged() {
        let mut board = load_board("../../examples/env_logger/env_logger.synth");
        board.nets[0].netclass = Some("PWR".to_string());
        board.netclasses.push(synth_ir::NetClass {
            name: "PWR".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: Some(synth_ir::Current(3_000_000)),
            plane: false,
            plane_layers: Vec::new(),
            max_length: None,
            max_skew: None,
            edge_rate: None,
            via_diameter: None,
            via_drill: None,
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        });
        let net = board.nets[0].id;
        let via = |x: i64| synth_pcb::Via {
            net,
            at: synth_geometry::Point::new(x, 0),
            drill_nm: 300_000,
            pad_diameter_nm: 600_000,
        };
        let one = Routing {
            vias: vec![via(0)],
            ..Routing::default()
        };
        let flagged = super::signal_integrity::check_via_current(&board, &one);
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert_eq!(flagged[0].code, "W-SYNTH-DRC-020");
        let two = Routing {
            vias: vec![via(0), via(1_000_000)],
            ..Routing::default()
        };
        assert!(super::signal_integrity::check_via_current(&board, &two).is_empty());
    }

    // ---- BUG-005: a via's annular pad is copper on every layer it passes ----
    //
    // Before the fix no rule put a via's pad into the copper set: `check_shorts`
    // and `check_copper_to_component_clearance` walked `routing.segments` only,
    // and `check_min_copper_clearance` paired segments with segments. A via
    // dropped on a foreign pad, or two vias whose rings overlapped, came back
    // clean. The fixture is a VBUS/GND pair of 0603s on a 60 mm board, placed by
    // hand far enough apart that no placement rule fires.

    fn mm(value: f64) -> i64 {
        synth_geometry::mm_to_nm(value)
    }

    /// [`via_fixture`]'s board, a legal placement, and its `(VBUS, GND)` nets.
    fn via_fixture() -> (Board, synth_place::Placement, NetId, NetId) {
        let board = board_from_source(
            r#"board "via_copper" { layers 2
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
                net "VBUS" { R1.p1 R2.p1 }
                net "GND" { R1.p2 R2.p2 }
            }"#,
        );
        let vbus = board
            .nets
            .iter()
            .find(|net| net.name == "VBUS")
            .expect("VBUS")
            .id;
        let gnd = board
            .nets
            .iter()
            .find(|net| net.name == "GND")
            .expect("GND")
            .id;
        let place = |refdes: &str, x_mm: f64, y_mm: f64| {
            let component = board
                .components
                .iter()
                .find(|component| component.refdes == refdes)
                .unwrap_or_else(|| panic!("{refdes}"));
            synth_place::ComponentPlacement {
                id: component.id,
                center: Point::new(mm(x_mm), mm(y_mm)),
                rotation: synth_geometry::Rotation::Zero,
                layer: synth_geometry::Layer::Top,
            }
        };
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::new(
                Point::new(0, 0),
                Point::new(mm(60.0), mm(60.0)),
            ),
            components: vec![place("R1", 10.0, 10.0), place("R2", 45.0, 45.0)],
        };
        (board, placement, vbus, gnd)
    }

    /// Where a pin's pad copper sits on the board, through the placement
    /// transform the exporter renders.
    fn pad_centre(
        board: &Board,
        placement: &synth_place::Placement,
        refdes: &str,
        pin: &str,
    ) -> Point {
        let component = board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .unwrap_or_else(|| panic!("{refdes}"));
        let placed = placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
            .expect("placed");
        let part = component.part.as_ref().expect("part");
        let pads = synth_layout::kicad_footprint_loader::pads(
            part.kicad_footprint.as_deref().expect("footprint"),
        )
        .expect("pads");
        let pad = pads
            .iter()
            .find(|pad| pad.number == pin)
            .unwrap_or_else(|| panic!("pin {pin}"));
        let origin = synth_place::footprint_origin(Some(part), placed);
        let (dx, dy) = synth_place::footprint_board_offset(pad.center_mm, placed);
        Point::new(origin.x_nm + dx, origin.y_nm + dy)
    }

    fn via(net: NetId, at: Point) -> synth_pcb::Via {
        synth_pcb::Via {
            net,
            at,
            drill_nm: mm(0.3),
            pad_diameter_nm: mm(0.6),
        }
    }

    fn drc_codes(
        board: &Board,
        placement: &synth_place::Placement,
        routing: &Routing,
    ) -> Vec<String> {
        check(
            board,
            placement,
            routing,
            &ManufacturerProfile::jlc_standard(),
        )
        .violations
        .iter()
        .map(|violation| violation.code.clone())
        .collect()
    }

    /// A VBUS via dropped on R1's GND pad is a hard short between the rail and
    /// its return, and must be reported as one.
    #[test]
    fn a_via_on_a_foreign_pad_is_a_short() {
        let (board, placement, vbus, gnd) = via_fixture();
        let routing = Routing {
            vias: vec![via(vbus, pad_centre(&board, &placement, "R1", "2"))],
            ..Routing::default()
        };
        let report = check(
            &board,
            &placement,
            &routing,
            &ManufacturerProfile::jlc_standard(),
        );
        let short = report
            .violations
            .iter()
            .find(|violation| violation.code == "E-SYNTH-DRC-008")
            .unwrap_or_else(|| {
                panic!("a via on a foreign pad must short: {:?}", report.violations)
            });
        assert!(
            short.nets.contains(&vbus) && short.nets.contains(&gnd),
            "{short:?}"
        );
    }

    /// Courtyards are per-side: a bottom part under a top part overlaps in
    /// plan but not in copper, and must not be reported; the same pair on
    /// one side must.
    #[test]
    fn courtyards_on_opposite_sides_may_overlap() {
        let board = board_from_source(
            r#"board "sides" { layers 2
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
                net "A" { R1.p1 R2.p1 }
                net "B" { R1.p2 R2.p2 }
            }"#,
        );
        let place = |refdes: &str, x_mm: f64, layer: synth_geometry::Layer| {
            let component = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .unwrap_or_else(|| panic!("{refdes}"));
            synth_place::ComponentPlacement {
                id: component.id,
                center: Point::new(mm(x_mm), mm(10.0)),
                rotation: synth_geometry::Rotation::Zero,
                layer,
            }
        };
        let placement = |layer_j: synth_geometry::Layer| synth_place::Placement {
            board_outline: synth_geometry::Rect::new(
                Point::new(0, 0),
                Point::new(mm(60.0), mm(60.0)),
            ),
            components: vec![
                place("R1", 10.0, synth_geometry::Layer::Top),
                place("R2", 10.4, layer_j),
            ],
        };
        let same_side =
            crate::rules::check_courtyard_overlap(&board, &placement(synth_geometry::Layer::Top));
        assert!(
            same_side
                .iter()
                .any(|v| v.message.contains("courtyards overlap")),
            "same-side overlap is reported: {same_side:?}"
        );
        let opposite = crate::rules::check_courtyard_overlap(
            &board,
            &placement(synth_geometry::Layer::Bottom),
        );
        assert!(
            opposite
                .iter()
                .all(|v| !v.message.contains("courtyards overlap")),
            "opposite-side overlap is board-separated, not a violation: {opposite:?}"
        );
    }

    /// A via ring that stops short of a foreign pad, but inside the clearance,
    /// is a copper-to-copper clearance violation, not a short.
    #[test]
    fn a_via_ring_near_a_foreign_pad_is_a_clearance_violation() {
        let (board, placement, vbus, _) = via_fixture();
        let pad = pad_centre(&board, &placement, "R1", "2");
        let codes_at = |offset_mm: f64| {
            let routing = Routing {
                vias: vec![via(
                    vbus,
                    Point::new(pad.x_nm + synth_geometry::mm_to_nm(offset_mm), pad.y_nm),
                )],
                ..Routing::default()
            };
            check(
                &board,
                &placement,
                &routing,
                &ManufacturerProfile::jlc_standard(),
            )
            .violations
            .iter()
            .map(|v| v.code.clone())
            .collect::<Vec<_>>()
        };
        assert_eq!(codes_at(0.75), ["E-SYNTH-DRC-007"]);
        assert!(codes_at(1.0).is_empty());
    }

    /// The same via in its own net's pad is the intended via-in-pad join, not a
    /// violation.
    #[test]
    fn a_via_inside_its_own_pad_passes() {
        let (board, placement, vbus, _) = via_fixture();
        let routing = Routing {
            vias: vec![via(vbus, pad_centre(&board, &placement, "R1", "1"))],
            ..Routing::default()
        };
        assert!(
            drc_codes(&board, &placement, &routing).is_empty(),
            "{:?}",
            drc_codes(&board, &placement, &routing)
        );
    }

    /// Two 0.6 mm pads on different nets with centres 0.2 mm apart overlap by
    /// 0.4 mm — the same hard short two traces would be, so the same clearance
    /// rule (E-002) must report it.
    #[test]
    fn two_vias_with_overlapping_rings_are_flagged() {
        let (board, placement, vbus, gnd) = via_fixture();
        let routing = Routing {
            vias: vec![
                via(vbus, Point::new(mm(30.0), mm(30.0))),
                via(gnd, Point::new(mm(30.0), mm(30.2))),
            ],
            ..Routing::default()
        };
        assert_eq!(
            drc_codes(&board, &placement, &routing),
            vec!["E-SYNTH-DRC-002".to_string()]
        );
    }

    /// 0.6 mm pads 0.73 mm apart leave 0.13 mm of copper gap, just over the
    /// 0.127 mm the profile requires: legal, and unchanged by the fix.
    /// Pads 0.6 mm wide, centres offset (0.4, 0.4) mm: the true gap is
    /// -0.034 mm (the rings overlap), though the Manhattan gap is +0.2 mm.
    #[test]
    fn two_diagonal_vias_with_overlapping_rings_are_flagged() {
        let (board, placement, vbus, gnd) = via_fixture();
        let routing = Routing {
            vias: vec![
                via(vbus, Point::new(mm(30.0), mm(30.0))),
                via(gnd, Point::new(mm(30.4), mm(30.4))),
            ],
            ..Routing::default()
        };
        assert_eq!(
            drc_codes(&board, &placement, &routing),
            vec!["E-SYNTH-DRC-002".to_string()]
        );
    }

    /// A 45-degree foreign trace passing 0.45 mm (centre to centreline) from
    /// a via: 0.45 - 0.3 - 0.1 = 0.05 mm, under the profile clearance.
    #[test]
    fn a_via_near_a_diagonal_foreign_trace_is_flagged() {
        let (board, placement, vbus, gnd) = via_fixture();
        let off = 0.45 / std::f64::consts::SQRT_2;
        let routing = Routing {
            segments: vec![synth_pcb::Segment {
                net: gnd,
                layer: synth_geometry::Layer::Top,
                start: Point::new(mm(20.0), mm(20.0)),
                end: Point::new(mm(40.0), mm(40.0)),
                width_nm: mm(0.2),
            }],
            vias: vec![via(vbus, Point::new(mm(30.0 + off), mm(30.0 - off)))],
            ..Routing::default()
        };
        let codes = drc_codes(&board, &placement, &routing);
        assert!(codes.iter().any(|c| c == "E-SYNTH-DRC-002"), "{codes:?}");
    }

    #[test]
    fn two_vias_at_the_profile_clearance_pass() {
        let (board, placement, vbus, gnd) = via_fixture();
        let routing = Routing {
            vias: vec![
                via(vbus, Point::new(mm(30.0), mm(30.0))),
                via(gnd, Point::new(mm(30.0), mm(30.73))),
            ],
            ..Routing::default()
        };
        assert!(
            drc_codes(&board, &placement, &routing).is_empty(),
            "{:?}",
            drc_codes(&board, &placement, &routing)
        );
    }

    /// The pad edge — not the drill edge `E-SYNTH-DRC-006` measures — is the
    /// copper that must keep the profile's 0.127 mm clearance. Here the pad edge
    /// is 0.055 mm from a foreign trace while the drill still clears its own,
    /// wider floor, which is how the bug's fixture passed every rule.
    #[test]
    fn a_via_pad_inside_the_clearance_of_a_foreign_trace_is_flagged() {
        let (board, placement, vbus, gnd) = via_fixture();
        let routing = Routing {
            segments: vec![synth_pcb::Segment {
                net: gnd,
                layer: synth_geometry::Layer::Top,
                start: Point::new(mm(20.0), mm(15.0)),
                end: Point::new(mm(40.0), mm(15.0)),
                width_nm: mm(0.2),
            }],
            vias: vec![via(vbus, Point::new(mm(30.0), mm(15.455)))],
            ..Routing::default()
        };
        assert_eq!(
            drc_codes(&board, &placement, &routing),
            vec!["E-SYNTH-DRC-002".to_string()]
        );
    }

    /// Exactly the profile's 0.127 mm of copper gap passes.
    #[test]
    fn a_via_pad_at_the_profile_clearance_from_a_foreign_trace_passes() {
        let (board, placement, vbus, gnd) = via_fixture();
        let routing = Routing {
            segments: vec![synth_pcb::Segment {
                net: gnd,
                layer: synth_geometry::Layer::Top,
                start: Point::new(mm(20.0), mm(15.0)),
                end: Point::new(mm(40.0), mm(15.0)),
                width_nm: mm(0.2),
            }],
            vias: vec![via(vbus, Point::new(mm(30.0), mm(15.527)))],
            ..Routing::default()
        };
        assert!(
            drc_codes(&board, &placement, &routing).is_empty(),
            "{:?}",
            drc_codes(&board, &placement, &routing)
        );
    }

    #[test]
    fn route_starts_alone_are_not_a_soldermask_sliver() {
        use synth_pcb::Segment;
        let board = board_from_source("board \"starts\" { layers 2 }");
        let placement = synth_place::Placement {
            board_outline: synth_geometry::Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(mm_to_nm(40.0), mm_to_nm(40.0)),
            ),
            components: Vec::new(),
        };
        let routing = Routing {
            segments: vec![
                Segment {
                    net: NetId(1),
                    layer: synth_geometry::Layer::Top,
                    start: synth_geometry::Point::new(mm_to_nm(15.0), mm_to_nm(10.0)),
                    end: synth_geometry::Point::new(mm_to_nm(15.0), mm_to_nm(15.0)),
                    width_nm: mm_to_nm(0.2),
                },
                Segment {
                    net: NetId(2),
                    layer: synth_geometry::Layer::Top,
                    start: synth_geometry::Point::new(mm_to_nm(15.05), mm_to_nm(10.0)),
                    end: synth_geometry::Point::new(mm_to_nm(15.05), mm_to_nm(15.0)),
                    width_nm: mm_to_nm(0.2),
                },
            ],
            ..Routing::default()
        };
        let report = check(
            &board,
            &placement,
            &routing,
            &ManufacturerProfile::jlc_standard(),
        );
        let slivers: Vec<_> = report
            .violations
            .iter()
            .filter(|v| v.code == "E-SYNTH-DRC-010")
            .collect();
        assert!(
            slivers.is_empty(),
            "traces have no solder-mask opening: {slivers:?}"
        );
    }

    fn two_0603s(second_x_mm: f64) -> (Board, synth_place::Placement) {
        use synth_place::{ComponentPlacement, Placement};
        let board = board_from_source(
            r#"board "mask" { layers 2
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
            }"#,
        );
        let place = |refdes: &str, x: f64| {
            let component = board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("component");
            ComponentPlacement {
                id: component.id,
                center: synth_geometry::Point::new(mm_to_nm(x), mm_to_nm(20.0)),
                rotation: synth_geometry::Rotation::Zero,
                layer: synth_geometry::Layer::Top,
            }
        };
        let placement = Placement {
            board_outline: synth_geometry::Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(mm_to_nm(40.0), mm_to_nm(40.0)),
            ),
            components: vec![place("R1", 10.0), place("R2", second_x_mm)],
        };
        (board, placement)
    }

    #[test]
    fn adjacent_mask_openings_under_the_floor_are_a_sliver() {
        // R_0603 pads reach 1.225 mm from the origin; at 12.60 their nearest
        // edges are 0.15 mm apart, and the 0.05 mm board mask expansion on
        // each leaves a 0.05 mm mask sliver under JLC's 0.1 mm floor.
        let (board, placement) = two_0603s(12.60);
        let report = check(
            &board,
            &placement,
            &Routing::default(),
            &ManufacturerProfile::jlc_standard(),
        );
        let slivers: Vec<_> = report
            .violations
            .iter()
            .filter(|v| v.code == "E-SYNTH-DRC-010")
            .collect();
        assert_eq!(slivers.len(), 1, "{:?}", report.violations);
        assert!(
            slivers[0].message.contains("0.050 mm"),
            "{}",
            slivers[0].message
        );
        assert!(
            slivers[0].message.contains("0.100 mm"),
            "{}",
            slivers[0].message
        );
        // A 0.15 mm mask gap meets the floor: 0.25 mm copper less 0.1 mm
        // total expansion leaves 0.15 mm.
        let (board, placement) = two_0603s(12.70);
        let report = check(
            &board,
            &placement,
            &Routing::default(),
            &ManufacturerProfile::jlc_standard(),
        );
        assert!(
            report
                .violations
                .iter()
                .all(|v| v.code != "E-SYNTH-DRC-010"),
            "{:?}",
            report.violations
        );
    }
}
