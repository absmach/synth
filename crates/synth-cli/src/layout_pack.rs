// SPDX-License-Identifier: Apache-2.0
//! The layout pack: every fact a placer and router outside Synth (typically a
//! language model) needs about one compiled design, written as a closed,
//! structured set of files.
//!
//! Each fact is read from the function the checks or the export use, not
//! restated: capacitor limits from `synth_place::fitness::support_limit`, net
//! classes from the table the export writes for KiCad, fab minimums from the
//! manufacturer profile, rule text from `docs/diagnostics`. A "must" in the
//! pack is a rule `synth drc DESIGN --board BOARD` enforces; a "should" is a
//! warning it reports. A fact Synth does not have is written as `null` with a
//! note, never guessed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use synth_ir::{Board, ProcessRequirement};

/// The pack's format version.
pub const PACK_VERSION: u32 = 1;

/// The coordinate rules every file uses, stated once and repeated in each.
pub const COORDINATES: &str = "KiCad board coordinates: millimetres, x to the right, y DOWN, viewed from the top side. A part's position is its footprint origin. Pad offsets are relative to that origin with the part unrotated on the top side. rotation_deg is 0, 90, 180 or 270, counter-clockwise as seen from the top (KiCad's convention). Never compute final pad positions by hand: after `synth build-board`, read them from pads.json.";

#[derive(Debug, Serialize, JsonSchema)]
pub struct Pack {
    pub board: BoardFacts,
    pub parts: PartsFile,
    pub placement: PlacementFile,
    pub nets: NetsFile,
    pub rules: RulesFile,
}

// ---------------------------------------------------------------- board.json

#[derive(Debug, Serialize, JsonSchema)]
pub struct BoardFacts {
    pub pack_version: u32,
    pub coordinates: &'static str,
    pub design: String,
    /// Copper layer names, top first. Tracks and zones use only these.
    pub copper_layers: Vec<String>,
    /// The largest board the design allows. `null` when the design declares
    /// none: then make it as small as the parts allow.
    pub max_outline_mm: Option<OutlineLimit>,
    pub outline_note: String,
    /// Parts on the bottom side are allowed only when this is true.
    pub double_sided_assembly: bool,
    pub via_in_pad_allowed: bool,
    pub fab: FabMinimums,
    /// The stackup the impedance and current widths were computed against.
    pub stackup: Value,
    /// True when the design declares its stackup; false means Synth's default
    /// for this layer count.
    pub stackup_declared: bool,
    /// The custom KiCad design rules the board is checked with (`.kicad_dru`).
    pub kicad_design_rules: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct OutlineLimit {
    pub width_mm: f64,
    pub height_mm: f64,
}

/// The manufacturer's limits. KiCad's DRC refuses anything finer.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FabMinimums {
    pub manufacturer: String,
    /// Where these limits come from: the manufacturer the design names, the
    /// limits the design states for itself, or the default profile.
    pub limits_source: String,
    pub min_track_width_mm: f64,
    pub min_clearance_mm: f64,
    pub min_copper_to_board_edge_mm: f64,
    pub min_drill_mm: f64,
    pub min_annular_ring_mm: f64,
    /// Drill plus twice the annular ring.
    pub min_via_diameter_mm: f64,
    pub min_hole_to_copper_mm: f64,
}

// ---------------------------------------------------------------- parts.json

#[derive(Debug, Serialize, JsonSchema)]
pub struct PartsFile {
    pub pack_version: u32,
    pub coordinates: &'static str,
    /// Every part on the board. Nothing else may be placed.
    pub parts: Vec<PartFacts>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PartFacts {
    #[serde(rename = "ref")]
    pub refdes: String,
    pub registry_part: String,
    pub mpn: Option<String>,
    pub kind: String,
    pub value: Option<String>,
    /// The KiCad footprint Synth draws. It cannot be changed.
    pub footprint: Option<String>,
    /// False when the footprint file was not found and Synth would draw a
    /// stand-in: the pads and courtyard below are then not real.
    pub footprint_found: bool,
    /// The courtyard rectangle, relative to the origin, part unrotated on top.
    /// Courtyards of different parts must not overlap (E-SYNTH-DRC-008).
    pub courtyard_mm: Rect,
    /// The part body, where the registry gives it.
    pub body_mm: Option<[f64; 2]>,
    pub pads: Vec<PadFacts>,
    /// Pad 1's offset, where the part has one.
    pub pin1_mm: Option<[f64; 2]>,
    /// Noisy, sensitive, rf, hot, temp-sensitive, stress-sensitive: used by
    /// the EMC placement warnings (W-SYNTH-DRC-021/026/027/028).
    pub roles: Vec<Value>,
    pub edge: Option<EdgeFacts>,
    pub antenna: Option<AntennaFacts>,
    pub may_go_on_bottom: bool,
    /// The design author's placement wish, where given.
    pub placement_hint: Option<Value>,
    pub group: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Rect {
    /// Centre offset from the footprint origin.
    pub center: [f64; 2],
    pub size: [f64; 2],
    /// True when Synth found no courtyard and assumed 10 x 10 mm.
    pub assumed: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PadFacts {
    pub number: String,
    /// The pin name, when the pad is an electrical pin.
    pub pin: Option<String>,
    /// The net the pad is on; `null` means unconnected: route nothing to it.
    pub net: Option<String>,
    /// Offset from the footprint origin, part unrotated on top.
    pub at_mm: [f64; 2],
    pub size_mm: [f64; 2],
    pub round: bool,
    /// `top`, `bottom` or `through` (a drilled pad on every copper layer).
    pub copper: &'static str,
    /// A mounting hole with no copper.
    pub npth: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EdgeFacts {
    /// True: the part is reached from outside the product and must sit on a
    /// board edge with its opening facing out (E-SYNTH-DRC-031).
    pub must_be_on_edge: bool,
    /// Which side of the unrotated footprint the plug goes in: top is -y.
    /// After placement it must face out of the edge it sits on
    /// (E-SYNTH-DRC-011).
    pub opening_face: Value,
    /// Distance from the origin to the opening, along that face.
    pub opening_offset_mm: Option<f64>,
    /// How far the opening may sit past the board edge [min, max]; [0, 0]
    /// is flush (E-SYNTH-DRC-024).
    pub overhang_mm: Option<[f64; 2]>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AntennaFacts {
    /// Which side of the unrotated footprint the antenna is on: top is -y.
    pub face: Value,
    /// Distance from the origin to the antenna end of the body.
    pub end_offset_mm: f64,
    /// The antenna end must be within this of the board edge it faces, or
    /// past it (E-SYNTH-DRC-032). No copper on any layer may sit under the
    /// antenna.
    pub max_recess_mm: f64,
}

// ------------------------------------------------------------ placement.json

#[derive(Debug, Serialize, JsonSchema)]
pub struct PlacementFile {
    pub pack_version: u32,
    pub coordinates: &'static str,
    /// Capacitors bound to a pin of a chip. Measured pad to pad between the
    /// bound pins, each must be within `max_distance_mm`
    /// (W-SYNTH-PLACE-003).
    pub support: Vec<SupportFacts>,
    /// Other parts that belong next to a chip (ESD, pull-ups, series parts):
    /// keep them close; no fixed limit.
    pub companions: Vec<CompanionFacts>,
    pub keepouts: Vec<Value>,
    pub groups: Vec<Value>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SupportFacts {
    pub anchor: String,
    pub anchor_pins: Vec<String>,
    pub member: String,
    pub member_pins: Vec<String>,
    pub net: Option<String>,
    pub role: Value,
    pub max_distance_mm: f64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CompanionFacts {
    pub anchor: String,
    pub member: String,
    pub role: Value,
    pub cluster: Value,
}

// ----------------------------------------------------------------- nets.json

#[derive(Debug, Serialize, JsonSchema)]
pub struct NetsFile {
    pub pack_version: u32,
    /// Each class's track width, clearance, via and pair geometry, exactly
    /// as KiCad's DRC will enforce them.
    pub classes: Value,
    /// Every net. Only these names may appear in copper.toml.
    pub nets: Vec<NetFacts>,
    pub diff_pairs: Vec<PairFacts>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct NetFacts {
    pub name: String,
    pub class: String,
    /// `REF.PAD` for every pad on the net.
    pub pads: Vec<String>,
    /// `REF.PAD PIN-NAME` for every pad, to read what the net is for.
    pub pins: Vec<String>,
    pub ground: bool,
    /// `critical` or `medium`: a net whose return current needs an unbroken
    /// ground under it and a ground via next to each signal via
    /// (W-SYNTH-DRC-016).
    pub return_path: Option<&'static str>,
    pub voltage_v: Option<f64>,
    pub current_a: Option<f64>,
    pub impedance_ohm: Option<f64>,
    pub max_length_mm: Option<f64>,
    /// Copper layers the net may use; empty means any.
    pub layers: Vec<String>,
    /// A plane (pour) net.
    pub plane: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PairFacts {
    pub positive: String,
    pub negative: String,
    pub max_skew_mm: Option<f64>,
}

// ---------------------------------------------------------------- rules.json

#[derive(Debug, Serialize, JsonSchema)]
pub struct RulesFile {
    pub pack_version: u32,
    pub checked_by: String,
    /// Checks with no code that block the board.
    pub always: Vec<&'static str>,
    pub rules: Vec<RuleFacts>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RuleFacts {
    pub code: &'static str,
    /// `must` blocks the board; `should` is a warning to fix or justify.
    pub level: &'static str,
    /// `placement` rules can be checked before any copper exists.
    pub stage: &'static str,
    pub title: String,
    pub summary: String,
}

/// The rules `synth drc --board` reports, with their documentation pages.
const RULES: &[(&str, &str, &str)] = &[
    ("E-SYNTH-DRC-008", "placement", ""),
    (
        "E-SYNTH-DRC-011",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-011.md"),
    ),
    (
        "E-SYNTH-DRC-024",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-024.md"),
    ),
    (
        "E-SYNTH-DRC-031",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-031.md"),
    ),
    (
        "E-SYNTH-DRC-032",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-032.md"),
    ),
    (
        "E-SYNTH-PLACE-009",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-PLACE-009.md"),
    ),
    (
        "E-SYNTH-BOARD-006",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-BOARD-006.md"),
    ),
    (
        "W-SYNTH-PLACE-003",
        "placement",
        include_str!("../../../docs/diagnostics/E-SYNTH-PLACE-003.md"),
    ),
    (
        "W-SYNTH-DRC-021",
        "placement",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-021.md"),
    ),
    (
        "W-SYNTH-DRC-034",
        "placement",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-034.md"),
    ),
    (
        "W-SYNTH-DRC-035",
        "placement",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-035.md"),
    ),
    (
        "W-SYNTH-DRC-026",
        "placement",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-026.md"),
    ),
    (
        "W-SYNTH-DRC-027",
        "placement",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-027.md"),
    ),
    (
        "W-SYNTH-DRC-028",
        "placement",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-028.md"),
    ),
    (
        "E-SYNTH-DRC-012",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-012.md"),
    ),
    (
        "E-SYNTH-DRC-014",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-014.md"),
    ),
    (
        "E-SYNTH-DRC-015",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-015.md"),
    ),
    (
        "E-SYNTH-DRC-018",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-018.md"),
    ),
    (
        "E-SYNTH-DRC-019",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-019.md"),
    ),
    (
        "E-SYNTH-DRC-023",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-023.md"),
    ),
    (
        "E-SYNTH-DRC-033",
        "routing",
        include_str!("../../../docs/diagnostics/E-SYNTH-DRC-033.md"),
    ),
    (
        "W-SYNTH-DRC-013",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-013.md"),
    ),
    (
        "W-SYNTH-DRC-016",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-016.md"),
    ),
    (
        "W-SYNTH-DRC-017",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-017.md"),
    ),
    (
        "W-SYNTH-DRC-020",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-020.md"),
    ),
    (
        "W-SYNTH-DRC-036",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-036.md"),
    ),
    (
        "W-SYNTH-DRC-040",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-040.md"),
    ),
    (
        "W-SYNTH-DRC-041",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-041.md"),
    ),
    (
        "W-SYNTH-DRC-042",
        "routing",
        include_str!("../../../docs/diagnostics/W-SYNTH-DRC-042.md"),
    ),
];

/// The full documentation page for a rule code, if the pack lists it.
#[must_use]
pub fn rule_page(code: &str) -> Option<&'static str> {
    RULES
        .iter()
        .find(|(c, _, _)| c.eq_ignore_ascii_case(code))
        .map(|(_, _, page)| *page)
}

const ALWAYS: &[&str] = &[
    "Every part of the design is on the board, with Synth's own footprint: not swapped, mirrored on its own side, or with a pad moved, resized or added (footprint identity).",
    "Every pad is on the net the design gives it, and no other (topology).",
    "Every net is fully connected through copper, and no two nets touch (connectivity rebuilt from the copper).",
    "KiCad's DRC is clean with zones refilled: clearances, track widths, drills, annular rings, copper to board edge, courtyards, unconnected items.",
];

// ------------------------------------------------------------------ building

/// Build the pack from a lowered design.
#[must_use]
pub fn build(board: &Board) -> Pack {
    let (profile, limits_source) = synth_drc::ManufacturerProfile::resolve_for_board(board);
    let mm = synth_geometry::nm_to_mm;
    let double_sided = board
        .required_processes
        .contains(&ProcessRequirement::DoubleSidedAssembly);
    let copper_layers = copper_layer_names(board.layers);

    let fab = FabMinimums {
        manufacturer: board
            .manufacturer
            .clone()
            .unwrap_or_else(|| profile.name.clone()),
        limits_source: limits_source.to_string(),
        min_track_width_mm: mm(profile.min_trace_width_nm),
        min_clearance_mm: mm(profile.min_copper_clearance_nm),
        min_copper_to_board_edge_mm: mm(profile.min_copper_to_edge_nm),
        min_drill_mm: mm(profile.min_drill_diameter_nm),
        min_annular_ring_mm: mm(profile.min_annular_ring_nm),
        min_via_diameter_mm: mm(profile.min_via_diameter_nm()),
        min_hole_to_copper_mm: mm(profile.min_drill_to_copper_nm),
    };
    let (max_outline_mm, outline_note) = match &board.outline {
        Some(outline) => (
            Some(OutlineLimit {
                width_mm: outline.width.to_mm(),
                height_mm: outline.height.to_mm(),
            }),
            format!(
                "The board must fit in {:.2} x {:.2} mm (E-SYNTH-BOARD-006). Smaller is fine.{}",
                outline.width.to_mm(),
                outline.height.to_mm(),
                outline
                    .reason
                    .as_deref()
                    .map_or_default(|r| format!(" Reason: {r}"))
            ),
        ),
        None => (
            None,
            "The design declares no outline: make the board as small as the parts and routing allow.".to_string(),
        ),
    };
    let board_facts = BoardFacts {
        pack_version: PACK_VERSION,
        coordinates: COORDINATES,
        design: board.name.clone(),
        copper_layers: copper_layers.clone(),
        max_outline_mm,
        outline_note,
        double_sided_assembly: double_sided,
        via_in_pad_allowed: board
            .required_processes
            .contains(&ProcessRequirement::ViaInPad),
        fab,
        stackup: serde_json::to_value(synth_geometry::StackupProfile::for_board(board))
            .unwrap_or(Value::Null),
        stackup_declared: synth_geometry::StackupProfile::declared(board).is_some(),
        kicad_design_rules: synth_kicad::kicad_design_rules(board),
    };

    // Which net each pin is on.
    let mut pin_net: BTreeMap<(u32, u32), String> = BTreeMap::new();
    for net in &board.nets {
        for endpoint in &net.endpoints {
            pin_net.insert((endpoint.component.0, endpoint.pin.0), net.name.clone());
        }
    }

    let mut parts = Vec::new();
    let mut net_pads: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let footprint_pads = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads);
        let found = footprint_pads.is_some();
        let ((cx, cy), (cw, ch)) = synth_layout::pcb_courtyard_geometry_for_part(part);
        let mut pads = Vec::new();
        for pad in footprint_pads.unwrap_or_default() {
            let pin = part
                .pins
                .iter()
                .enumerate()
                .find(|(_, pin)| pin.number.0 == pad.number);
            let net = pin.and_then(|(index, _)| {
                pin_net
                    .get(&(component.id.0, u32::try_from(index).unwrap_or(u32::MAX)))
                    .cloned()
            });
            if let Some(net) = &net {
                net_pads.entry(net.clone()).or_default().push((
                    format!("{}.{}", component.refdes, pad.number),
                    pin.map_or_default(|(_, pin)| pin.name.clone()),
                ));
            }
            pads.push(PadFacts {
                number: pad.number.clone(),
                pin: pin.map(|(_, pin)| pin.name.clone()),
                net,
                at_mm: [round(pad.center_mm.0), round(pad.center_mm.1)],
                size_mm: [round(pad.size_mm.0), round(pad.size_mm.1)],
                round: pad.round,
                copper: match pad.copper_layers {
                    synth_layout::kicad_footprint_loader::PadCopperLayers::Front => "top",
                    synth_layout::kicad_footprint_loader::PadCopperLayers::Back => "bottom",
                    _ => "through",
                },
                npth: pad.is_npth,
            });
        }
        let pin1_mm = pads.iter().find(|p| p.number == "1").map(|p| p.at_mm);
        let dims = part.footprint_dimensions.as_ref();
        let edge = dims.and_then(|d| {
            let face = d.mating_face?;
            Some(EdgeFacts {
                must_be_on_edge: d.edge_mount,
                opening_face: serde_json::to_value(face).unwrap_or(Value::Null),
                opening_offset_mm: d.mating_plane_offset_mm,
                overhang_mm: d.mating_overhang_mm,
            })
        });
        let antenna = dims.and_then(|d| {
            Some(AntennaFacts {
                face: serde_json::to_value(d.antenna_face?).unwrap_or(Value::Null),
                end_offset_mm: d.antenna_plane_offset_mm?,
                max_recess_mm: synth_place::floorplan::ANTENNA_RECESS_TOLERANCE_MM,
            })
        });
        let one_pad = pads.len() == 1;
        parts.push(PartFacts {
            refdes: component.refdes.clone(),
            registry_part: part.id.to_string(),
            mpn: part.mpn.clone(),
            kind: part.kind.clone(),
            value: component.value.clone(),
            footprint: part.kicad_footprint.clone(),
            footprint_found: found,
            courtyard_mm: Rect {
                center: [round(cx), round(cy)],
                size: [round(cw), round(ch)],
                assumed: !found,
            },
            body_mm: dims.map(|d| [d.width_mm, d.height_mm]),
            pads,
            pin1_mm,
            roles: synth_place::roles::roles_of(component)
                .into_iter()
                .filter_map(|r| serde_json::to_value(r.role).ok())
                .collect(),
            edge,
            antenna,
            may_go_on_bottom: double_sided || one_pad,
            placement_hint: component
                .placement_hint
                .as_ref()
                .and_then(|h| serde_json::to_value(h).ok()),
            group: component.group.clone(),
        });
    }

    let mut support = Vec::new();
    let mut companions = Vec::new();
    for cluster in synth_ir::recognize_clusters(board) {
        let Some(anchor) = board.component(cluster.anchor) else {
            continue;
        };
        for member in &cluster.members {
            let Some(other) = board.component(member.component) else {
                continue;
            };
            if synth_place::fitness::is_support_role(member.role) {
                let pins_of = |c: &synth_ir::Component, pin: synth_ir::PinId| -> Vec<String> {
                    c.part
                        .as_ref()
                        .and_then(|p| p.pins.get(pin.0 as usize))
                        .map_or_default(|p| vec![format!("{}.{}", c.refdes, p.number.0)])
                };
                support.push(SupportFacts {
                    anchor: anchor.refdes.clone(),
                    anchor_pins: pins_of(anchor, member.binding.anchor_pin),
                    member: other.refdes.clone(),
                    member_pins: pins_of(other, member.binding.member_pin),
                    net: board.net(member.binding.net).map(|n| n.name.clone()),
                    role: serde_json::to_value(member.role).unwrap_or(Value::Null),
                    max_distance_mm: synth_place::fitness::support_limit(
                        anchor.part.as_ref(),
                        member.binding.anchor_pin,
                        member.role,
                    ),
                });
            } else {
                companions.push(CompanionFacts {
                    anchor: anchor.refdes.clone(),
                    member: other.refdes.clone(),
                    role: serde_json::to_value(member.role).unwrap_or(Value::Null),
                    cluster: serde_json::to_value(cluster.kind).unwrap_or(Value::Null),
                });
            }
        }
    }

    let classes: BTreeMap<String, String> = synth_layout::netclass::classify_nets(board)
        .into_iter()
        .map(|a| (a.net_name, a.class))
        .collect();
    let ground: BTreeSet<String> = synth_drc::ground_net_names(board).into_iter().collect();
    let critical: BTreeSet<String> = synth_drc::return_path_critical_net_names(board)
        .into_iter()
        .collect();
    let medium: BTreeSet<String> = synth_drc::return_path_medium_net_names(board)
        .into_iter()
        .collect();
    let mut nets = Vec::new();
    for net in &board.nets {
        let class_name = classes
            .get(&net.name)
            .cloned()
            .unwrap_or_else(|| "Default".to_string());
        let declared = board.netclasses.iter().find(|c| c.name == class_name);
        let mut members = net_pads.remove(&net.name).unwrap_or_default();
        members.sort();
        members.dedup();
        nets.push(NetFacts {
            name: net.name.clone(),
            class: class_name,
            pads: members.iter().map(|(pad, _)| pad.clone()).collect(),
            pins: members
                .iter()
                .map(|(pad, pin)| format!("{pad} {pin}").trim().to_string())
                .collect(),
            ground: ground.contains(&net.name),
            return_path: if critical.contains(&net.name) {
                Some("critical")
            } else if medium.contains(&net.name) {
                Some("medium")
            } else {
                None
            },
            voltage_v: net.voltage.map(synth_ir::Voltage::to_v),
            current_a: declared
                .and_then(|c| c.current)
                .map(synth_ir::Current::to_amps),
            impedance_ohm: declared
                .and_then(|c| c.impedance)
                .map(synth_ir::Impedance::to_ohms),
            max_length_mm: declared
                .and_then(|c| c.max_length)
                .map(synth_ir::Length::to_mm),
            layers: declared.map_or_default(|c| c.layers.clone()),
            plane: declared.is_some_and(|c| c.plane),
        });
    }
    let diff_pairs = synth_ir::resolve_pairs_with_budgets(board)
        .into_iter()
        .filter_map(|(pair, skew)| {
            Some(PairFacts {
                positive: board.net(pair.positive_net)?.name.clone(),
                negative: board.net(pair.negative_net)?.name.clone(),
                max_skew_mm: skew.map(mm),
            })
        })
        .collect();

    let rules = RULES
        .iter()
        .map(|(code, stage, page)| {
            let (title, summary) = if page.is_empty() {
                (
                    "courtyards overlap".to_string(),
                    "Two parts' courtyards overlap: move them apart until no courtyard touches another.".to_string(),
                )
            } else {
                page_title_and_summary(page)
            };
            RuleFacts {
                code,
                level: if code.starts_with('E') { "must" } else { "should" },
                stage,
                title,
                summary,
            }
        })
        .collect();

    Pack {
        board: board_facts,
        parts: PartsFile {
            pack_version: PACK_VERSION,
            coordinates: COORDINATES,
            parts,
        },
        placement: PlacementFile {
            pack_version: PACK_VERSION,
            coordinates: COORDINATES,
            support,
            companions,
            keepouts: board
                .keepouts
                .iter()
                .filter_map(|k| serde_json::to_value(k).ok())
                .collect(),
            groups: board
                .groups
                .iter()
                .filter_map(|g| serde_json::to_value(g).ok())
                .collect(),
        },
        nets: NetsFile {
            pack_version: PACK_VERSION,
            classes: synth_kicad::kicad_net_classes(board),
            nets,
            diff_pairs,
        },
        rules: RulesFile {
            pack_version: PACK_VERSION,
            checked_by: "synth drc DESIGN --board BOARD".to_string(),
            always: ALWAYS.to_vec(),
            rules,
        },
    }
}

/// `F.Cu`, `In1.Cu`, …, `B.Cu` for a layer count.
fn copper_layer_names(layers: u32) -> Vec<String> {
    let mut names = vec!["F.Cu".to_string()];
    for inner in 1..layers.saturating_sub(1) {
        names.push(format!("In{inner}.Cu"));
    }
    if layers > 1 {
        names.push("B.Cu".to_string());
    }
    names
}

/// A doc page's title (after the code in its heading) and first paragraph.
fn page_title_and_summary(page: &str) -> (String, String) {
    let mut lines = page.lines();
    let title = lines
        .next()
        .and_then(|h| h.split_once(" — ").map(|(_, t)| t.trim().to_string()))
        .unwrap_or_default();
    let summary = lines
        .skip_while(|l| l.trim().is_empty() || l.starts_with("**"))
        .take_while(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (title, summary)
}

fn round(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}

// ------------------------------------------------------------------ writing

/// The instructions the pack opens with: what the board is, the order of
/// work, the two input files and how each stage is checked.
#[must_use]
pub fn layout_md(pack: &Pack, design_path: &str) -> String {
    let b = &pack.board;
    let f = &b.fab;
    let mut s = String::new();
    let _ = writeln!(s, "# Layout pack: {}\n", b.design);
    let _ = writeln!(
        s,
        "You place and route this board. Synth compiled the circuit; it is fixed. You decide where each part goes and draw the copper. Synth builds the KiCad board from what you write and judges it. Work only from the files in this folder and from Synth's answers: do not assume a part, pad, net, size or rule that is not written here. A value written as null is unknown: do not invent it.\n"
    );
    let _ = writeln!(s, "## The board\n");
    let _ = writeln!(
        s,
        "- {} parts, {} nets, copper layers: {}.",
        pack.parts.parts.len(),
        pack.nets.nets.len(),
        b.copper_layers.join(", ")
    );
    let _ = writeln!(s, "- Outline: {}", b.outline_note);
    let _ = writeln!(
        s,
        "- Bottom side: {}",
        if b.double_sided_assembly {
            "allowed (the design declares double-sided assembly)."
        } else {
            "parts with more than one pad must be on the top (E-SYNTH-PLACE-009)."
        }
    );
    let _ = writeln!(
        s,
        "- Fab minimums ({}): track {} mm, clearance {} mm, copper to board edge {} mm, drill {} mm, annular ring {} mm, via diameter {} mm. They come from {}.",
        f.manufacturer,
        f.min_track_width_mm,
        f.min_clearance_mm,
        f.min_copper_to_board_edge_mm,
        f.min_drill_mm,
        f.min_annular_ring_mm,
        f.min_via_diameter_mm,
        f.limits_source
    );
    let edge_parts: Vec<String> = pack
        .parts
        .parts
        .iter()
        .filter(|p| p.edge.as_ref().is_some_and(|e| e.must_be_on_edge))
        .map(|p| p.refdes.clone())
        .collect();
    if !edge_parts.is_empty() {
        let _ = writeln!(
            s,
            "- Must be on a board edge, opening facing out: {}.",
            edge_parts.join(", ")
        );
    }
    let antennas: Vec<String> = pack
        .parts
        .parts
        .iter()
        .filter(|p| p.antenna.is_some())
        .map(|p| p.refdes.clone())
        .collect();
    if !antennas.is_empty() {
        let _ = writeln!(
            s,
            "- Antenna must reach the board edge, nothing under it: {}.",
            antennas.join(", ")
        );
    }
    let _ = writeln!(
        s,
        "- Capacitors bound to chip pins: {} (each with its own maximum distance).\n",
        pack.placement.support.len()
    );
    let _ = writeln!(s, "## Coordinates\n\n{COORDINATES}\n");
    let _ = writeln!(s, "## Files\n");
    for (file, what) in [
        (
            "board.json",
            "layers, outline limit, fab minimums, stackup, KiCad design rules",
        ),
        (
            "parts.json",
            "every part: footprint, courtyard, pads with nets, edge and antenna needs, roles, the author's placement wishes",
        ),
        (
            "placement.json",
            "capacitors bound to chip pins with their maximum distances, companions, keep-outs, groups",
        ),
        (
            "nets.json",
            "every net with its pads and class; the classes' widths and clearances as KiCad checks them; diff pairs",
        ),
        (
            "rules.json",
            "every rule the board is judged by: must (blocks) or should (warning)",
        ),
        (
            "schema/",
            "a JSON Schema for each file above and for the two files you write",
        ),
    ] {
        let _ = writeln!(s, "- `{file}`: {what}.");
    }
    let _ = writeln!(
        s,
        "\nAsk instead of guessing: `synth facts {design_path} part REF`, `synth facts {design_path} net NAME`, `synth facts {design_path} rule CODE`.\n"
    );
    let _ = writeln!(s, "## What you write\n");
    let _ = writeln!(
        s,
        "Two TOML files, nothing else. Synth refuses an unknown field, part, net or layer, a part left out or placed twice, and a rotation that is not a quarter turn, and says which.\n"
    );
    let example_ref = pack.parts.parts.first().map_or("U1", |p| p.refdes.as_str());
    let _ = writeln!(
        s,
        "`placement.toml`:\n\n```toml\nversion = 1\noutline_mm = [[0, 0], [40, 0], [40, 30], [0, 30]]   # closed polygon\n\n[[part]]\nref = \"{example_ref}\"\nx_mm = 12.5          # footprint origin\ny_mm = 8.0\nrotation_deg = 90    # 0, 90, 180 or 270\nside = \"top\"         # or \"bottom\"\n```\n"
    );
    let net_example = pack.nets.nets.first().map_or("GND", |n| n.name.as_str());
    let _ = writeln!(
        s,
        "`copper.toml`:\n\n```toml\nversion = 1\n\n[[track]]\nnet = \"{net_example}\"\nlayer = \"F.Cu\"\nwidth_mm = 0.25\npoints_mm = [[10, 5], [14, 5], [14, 9]]   # straight segments through these points\n\n[[via]]\nnet = \"{net_example}\"\nat_mm = [14, 9]\ndrill_mm = 0.3\ndiameter_mm = 0.6\n\n[[zone]]                 # a pour; KiCad fills it around other nets\nnet = \"{net_example}\"\nlayer = \"B.Cu\"\noutline_mm = [[0, 0], [40, 0], [40, 30], [0, 30]]\n```\n"
    );
    let _ = writeln!(s, "## Order of work\n");
    let _ = writeln!(
        s,
        "1. **Outline and edge parts.** Put every must-be-on-edge part and every antenna on the edge it needs, facing out."
    );
    let _ = writeln!(
        s,
        "2. **Chips.** Place the chips, leaving room around them for their bound capacitors and for routing out of fine-pitch pins."
    );
    let _ = writeln!(
        s,
        "3. **Bound parts.** Put each capacitor in placement.json `support` within its `max_distance_mm` of the pins it serves, then the companions."
    );
    let _ = writeln!(
        s,
        "4. **Check the placement.** Run:\n\n   ```\n   synth build-board {design_path} --placement placement.toml --out board.kicad_pcb\n   synth drc {design_path} --board board.kicad_pcb\n   ```\n\n   Fix every `placement` finding before routing. Unconnected nets are expected at this stage. `build-board` also writes `pads.json` next to the board: every pad's exact board position, layer and net. Route from those coordinates."
    );
    let _ = writeln!(
        s,
        "5. **Route.** Let Synth's router draw the copper for your placement, then fix what it leaves:\n\n   ```\n   synth route {design_path} --placement placement.toml --copper-out copper.toml\n   ```\n\n   It routes with FastRoute, and with FreeRouting when FastRoute does not finish the board. It writes every track, via and pour it drew into `copper.toml`, in the format above. Unrouted nets and findings are yours to fix by editing that file: move or add tracks, vias and pours. To route by hand instead, write `copper.toml` yourself: ground and power first (a ground pour on a full layer is usual on two layers), then nets with a class rule (width, impedance, pairs), then the rest. Every track at least its class `track_width`, every gap at least its class `clearance`, every via at least the fab minimums."
    );
    let _ = writeln!(
        s,
        "6. **Check the board.** Run the same two commands with `--copper copper.toml`. The board is done when `synth drc` exits 0. Fix every `must`; fix each `should` or say why it cannot be.\n"
    );
    let _ = writeln!(s, "## Rules the board is judged by\n");
    for line in &pack.rules.always {
        let _ = writeln!(s, "- {line}");
    }
    for rule in &pack.rules.rules {
        let _ = writeln!(
            s,
            "- `{}` ({}, {}): {}",
            rule.code, rule.level, rule.stage, rule.title
        );
    }
    s
}

/// Write the pack into `dir`: LAYOUT.md, the five JSON files and their
/// schemas.
pub fn write(pack: &Pack, design_path: &str, dir: &std::path::Path) -> anyhow::Result<Vec<String>> {
    use synth_kicad::model_layout::{ModelCopper, ModelPlacement};
    std::fs::create_dir_all(dir.join("schema"))?;
    let mut written = Vec::new();
    let mut put = |name: &str, text: String| -> anyhow::Result<()> {
        std::fs::write(dir.join(name), text)?;
        written.push(name.to_string());
        Ok(())
    };
    put("LAYOUT.md", layout_md(pack, design_path))?;
    put("board.json", serde_json::to_string_pretty(&pack.board)?)?;
    put("parts.json", serde_json::to_string_pretty(&pack.parts)?)?;
    put(
        "placement.json",
        serde_json::to_string_pretty(&pack.placement)?,
    )?;
    put("nets.json", serde_json::to_string_pretty(&pack.nets)?)?;
    put("rules.json", serde_json::to_string_pretty(&pack.rules)?)?;
    let schemas = [
        (
            "schema/board.schema.json",
            schemars::schema_for!(BoardFacts),
        ),
        ("schema/parts.schema.json", schemars::schema_for!(PartsFile)),
        (
            "schema/placement.schema.json",
            schemars::schema_for!(PlacementFile),
        ),
        ("schema/nets.schema.json", schemars::schema_for!(NetsFile)),
        ("schema/rules.schema.json", schemars::schema_for!(RulesFile)),
        (
            "schema/placement.toml.schema.json",
            schemars::schema_for!(ModelPlacement),
        ),
        (
            "schema/copper.toml.schema.json",
            schemars::schema_for!(ModelCopper),
        ),
    ];
    for (name, schema) in schemas {
        put(name, serde_json::to_string_pretty(&schema)?)?;
    }
    Ok(written)
}

/// One part, net or rule from the pack, for `synth facts`.
#[must_use]
pub fn fact(pack: &Pack, kind: &str, name: &str) -> Option<Value> {
    match kind {
        "part" => pack
            .parts
            .parts
            .iter()
            .find(|p| p.refdes == name)
            .and_then(|part| {
                let mut value = serde_json::to_value(part).ok()?;
                let support: Vec<&SupportFacts> = pack
                    .placement
                    .support
                    .iter()
                    .filter(|s| s.anchor == name || s.member == name)
                    .collect();
                value["support"] = serde_json::to_value(support).ok()?;
                Some(value)
            }),
        "net" => pack
            .nets
            .nets
            .iter()
            .find(|n| n.name == name)
            .and_then(|net| {
                let mut value = serde_json::to_value(net).ok()?;
                let class = pack
                    .nets
                    .classes
                    .as_array()
                    .and_then(|c| c.iter().find(|c| c["name"] == net.class.as_str()))
                    .cloned()
                    .unwrap_or(Value::Null);
                value["class_rules"] = class;
                Some(value)
            }),
        "rule" => pack
            .rules
            .rules
            .iter()
            .find(|r| r.code.eq_ignore_ascii_case(name))
            .map(|rule| {
                serde_json::json!({
                    "code": rule.code,
                    "level": rule.level,
                    "stage": rule.stage,
                    "title": rule.title,
                    "page": rule_page(rule.code).filter(|p| !p.is_empty()).unwrap_or(&rule.summary),
                })
            }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copper_layers_are_named_top_inner_bottom() {
        assert_eq!(copper_layer_names(2), vec!["F.Cu", "B.Cu"]);
        assert_eq!(
            copper_layer_names(4),
            vec!["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
        );
    }

    #[test]
    fn every_listed_rule_has_a_title_and_summary() {
        for (code, _, page) in RULES {
            if page.is_empty() {
                continue;
            }
            let (title, summary) = page_title_and_summary(page);
            assert!(!title.is_empty(), "{code} has no title");
            assert!(!summary.is_empty(), "{code} has no summary");
        }
    }

    #[test]
    fn power_layout_rules_are_available_to_the_design_context() {
        for (code, title) in [
            ("W-SYNTH-DRC-034", "surge clamp far from where power enters"),
            ("W-SYNTH-DRC-035", "bulk capacitor far from its rail"),
            (
                "W-SYNTH-DRC-036",
                "switching node leaves its layer or is too thin",
            ),
            ("W-SYNTH-DRC-040", "signal routed under a converter"),
            (
                "W-SYNTH-DRC-041",
                "converter ground pin misses the exposed pad",
            ),
            (
                "W-SYNTH-DRC-042",
                "protection part on a branch of a fast pair",
            ),
        ] {
            let page = rule_page(code).unwrap_or_else(|| panic!("{code} is missing from RULES"));
            assert!(page.contains(title), "{code} has the wrong page: {page}");
        }
    }
}
