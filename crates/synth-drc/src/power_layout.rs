// SPDX-License-Identifier: Apache-2.0

//! Power layout rules: mistakes that pass every clearance and connectivity
//! check and still leave a power supply that works badly.
//!
//! - `W-SYNTH-DRC-034`: a surge clamp far from the connector its rail comes in
//!   on. The surge travels the board before it meets the clamp, and the
//!   inductance of that run adds to the clamping voltage.
//! - `W-SYNTH-DRC-035`: a bulk capacitor far from everything its rail joins,
//!   so it holds up neither the input nor a load.
//! - `W-SYNTH-DRC-036`: a converter's switching node that changes layer, runs
//!   on an inner layer, or is too thin for the converter's output current.
//!
//! The distances are Synth's own limits; they are generous, because the guides
//! say "close" without a number. A clamp or capacitor whose rail leads to no
//! part it could serve is not judged.

use std::collections::{BTreeMap, BTreeSet};

use synth_geometry::{Point, nm_to_mm};
use synth_ir::current::{is_protection_part, power_tree};
use synth_ir::{Board, Component, ComponentId, NetId, PowerDomainMap, infer_power_domains};
use synth_place::Placement;
use synth_registry::{ElectricalType, PinCapability};

use crate::Violation;
use crate::pcb_read::PcbBoard;
use crate::plane_split::net_name;

/// Farthest a surge clamp may sit from the connector its rail enters on,
/// centre to centre, in mm.
const CLAMP_TO_ENTRY_MAX_MM: f64 = 25.0;

/// Farthest a bulk capacitor may sit from the nearest part its rail joins,
/// centre to centre, in mm.
const BULK_CAP_MAX_MM: f64 = 30.0;

/// From this value up a capacitor is bulk storage rather than decoupling.
const BULK_MIN_UF: f64 = 22.0;

/// Parts in series (fuse, polarity transistor, ferrite) followed from a clamp
/// back to the connector.
const MAX_SERIES_PARTS: usize = 4;

/// Where power-supply parts ended up. Codes `W-SYNTH-DRC-034` and
/// `W-SYNTH-DRC-035`.
#[must_use]
pub(crate) fn check_power_placement(board: &Board, placement: &Placement) -> Vec<Violation> {
    let domains = infer_power_domains(board);
    let nets = nets_by_component(board);
    let at: BTreeMap<ComponentId, Point> = placement
        .components
        .iter()
        .map(|placed| (placed.id, placed.center))
        .collect();
    let mut out = Vec::new();
    for component in board.components.iter().filter(|part| !part.dnp) {
        let Some(&here) = at.get(&component.id) else {
            continue;
        };
        let Some(rail) = rail_to_ground(component.id, &nets, &domains) else {
            continue;
        };
        if is_surge_clamp(component) {
            let entries = entry_connectors(board, rail, &nets, &domains);
            if let Some((mm, entry)) = nearest(here, &entries, &at)
                && mm > CLAMP_TO_ENTRY_MAX_MM
            {
                out.push(far(
                    board,
                    "W-SYNTH-DRC-034",
                    (component, here, rail),
                    entry,
                    &format!(
                        "surge clamp {} is {mm:.1} mm from {}, the nearest connector its rail leads \
                         to; beyond {CLAMP_TO_ENTRY_MAX_MM:.0} mm a surge reaches other parts before \
                         the clamp",
                        component.refdes,
                        refdes(board, entry),
                    ),
                ));
            }
        } else if component.kind.as_str() == "capacitor"
            && microfarads(component).is_some_and(|uf| uf >= BULK_MIN_UF)
        {
            let served = served_parts(board, rail, &nets);
            if let Some((mm, other)) = nearest(here, &served, &at)
                && mm > BULK_CAP_MAX_MM
            {
                out.push(far(
                    board,
                    "W-SYNTH-DRC-035",
                    (component, here, rail),
                    other,
                    &format!(
                        "bulk capacitor {} is {mm:.1} mm from {}, the nearest part on its rail; \
                         beyond {BULK_CAP_MAX_MM:.0} mm it supports neither the input nor a load",
                        component.refdes,
                        refdes(board, other),
                    ),
                ));
            }
        }
    }
    out
}

/// The routed copper of every converter's switching node. Code
/// `W-SYNTH-DRC-036`.
///
/// Reads the board file, because only it has the copper areas: a node drawn as
/// a pour is wide however thin the tracks inside it are.
#[must_use]
pub fn check_switch_nodes(board: &Board, pcb: &PcbBoard) -> Vec<Violation> {
    let tree = power_tree(board);
    let mut out = Vec::new();
    for net in &board.nets {
        let Some(converter) = net.endpoints.iter().find_map(|endpoint| {
            board
                .pin(endpoint.component, endpoint.pin)
                .is_some_and(|pin| pin.capabilities.contains(&PinCapability::SwitchNode))
                .then_some(endpoint.component)
        }) else {
            continue;
        };
        let on_net = |code: Option<u32>, name: Option<&String>| {
            net_name(pcb, code, name).is_some_and(|found| found == net.name)
        };
        let tracks: Vec<_> = pcb
            .segments
            .iter()
            .chain(&pcb.arc_chords)
            .filter(|track| on_net(track.net, track.net_name.as_ref()))
            .collect();
        let vias: Vec<_> = pcb
            .vias
            .iter()
            .filter(|via| on_net(via.net, via.net_name.as_ref()))
            .collect();
        let poured = pcb
            .zones
            .iter()
            .any(|zone| zone.filled && !zone.rule_area && on_net(zone.net, zone.net_name.as_ref()));

        let mut faults = Vec::new();
        let layers: BTreeSet<&str> = tracks.iter().map(|track| track.layer.as_str()).collect();
        if !vias.is_empty() {
            faults.push(format!("changes layer through {} via(s)", vias.len()));
        }
        let inner: Vec<&str> = layers
            .iter()
            .copied()
            .filter(|layer| !matches!(*layer, "F.Cu" | "B.Cu"))
            .collect();
        if !inner.is_empty() {
            faults.push(format!("runs on inner layer {}", inner.join(", ")));
        }
        let output_ma = tree
            .regulator_outputs
            .get(&converter)
            .into_iter()
            .flatten()
            .filter_map(|rail| tree.currents.get(rail))
            .map(|current| current.ma)
            .fold(0.0, f64::max);
        if let Some(widest) = tracks.iter().map(|track| track.width_nm).max()
            && !poured
            && output_ma > 0.0
        {
            #[allow(clippy::cast_possible_truncation)] // mA to uA, far below i64::MAX
            let needed = crate::current_width_nm(board, (output_ma * 1000.0).round() as i64);
            if widest < needed {
                faults.push(format!(
                    "is at most {:.2} mm wide where {:.2} A needs about {:.2} mm",
                    nm_to_mm(widest),
                    output_ma / 1000.0,
                    nm_to_mm(needed),
                ));
            }
        }
        if faults.is_empty() {
            continue;
        }
        let spot = vias
            .first()
            .map(|via| via.at)
            .or_else(|| tracks.first().map(|track| track.start));
        let who = refdes(board, converter);
        out.push(Violation {
            code: "W-SYNTH-DRC-036".to_string(),
            message: format!(
                "switching node `{}` of {who} {}; keep it short, wide and on the converter's own \
                 layer",
                net.name,
                faults.join(" and "),
            ),
            witness: spot.iter().map(|at| Point::new(at.x_nm, at.y_nm)).collect(),
            nets: vec![net.id],
            components: vec![who],
            pos_mm: spot.map(|at| (nm_to_mm(at.x_nm), nm_to_mm(at.y_nm))),
            suggested_override: None,
        });
    }
    out
}

fn far(
    board: &Board,
    code: &str,
    (component, here, rail): (&Component, Point, NetId),
    other: ComponentId,
    message: &str,
) -> Violation {
    Violation {
        code: code.to_string(),
        message: message.to_string(),
        witness: vec![here],
        nets: vec![rail],
        components: vec![component.refdes.clone(), refdes(board, other)],
        pos_mm: Some((nm_to_mm(here.x_nm), nm_to_mm(here.y_nm))),
        suggested_override: None,
    }
}

fn refdes(board: &Board, id: ComponentId) -> String {
    board
        .component(id)
        .map_or_else(|| format!("U{}", id.0), |part| part.refdes.clone())
}

fn nets_by_component(board: &Board) -> BTreeMap<ComponentId, BTreeSet<NetId>> {
    let mut nets: BTreeMap<ComponentId, BTreeSet<NetId>> = BTreeMap::new();
    for net in &board.nets {
        for endpoint in &net.endpoints {
            nets.entry(endpoint.component).or_default().insert(net.id);
        }
    }
    nets
}

fn is_ground(domains: &PowerDomainMap, net: NetId) -> bool {
    domains
        .get(net)
        .is_some_and(synth_ir::PowerDomainKind::is_ground)
}

/// The rail a two-net part holds to ground, or `None` for any other part: a
/// clamp array on a pair of data lines, a series diode, a coupling capacitor.
fn rail_to_ground(
    part: ComponentId,
    nets: &BTreeMap<ComponentId, BTreeSet<NetId>>,
    domains: &PowerDomainMap,
) -> Option<NetId> {
    let own = nets.get(&part)?;
    let mut rails = own.iter().filter(|net| !is_ground(domains, **net));
    let rail = *rails.next()?;
    (own.len() == 2
        && rails.next().is_none()
        && domains
            .get(rail)
            .is_some_and(synth_ir::PowerDomainKind::is_rail))
    .then_some(rail)
}

/// A diode made to absorb a surge: a protection part that is not a fuse or a
/// reverse-polarity diode.
fn is_surge_clamp(component: &Component) -> bool {
    component.part.as_ref().is_some_and(|part| {
        let text = format!(
            "{} {}",
            part.id.as_str(),
            part.description.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase();
        is_protection_part(part) && (text.contains("tvs") || text.contains("varistor"))
    })
}

/// A part power passes straight through on its way in from a connector. A
/// resistor is not one: from a rail it is nearly always a divider or a pull-up,
/// and leads to a signal.
fn is_series_part(component: &Component) -> bool {
    matches!(
        component.kind.as_str(),
        "fuse" | "diode" | "inductor" | "ferrite" | "transistor" | "mosfet" | "switch"
    )
}

/// The connectors a rail leads to, directly or through parts in series. Which
/// of them power comes in on the board does not say, so all of them count, and a
/// clamp beside any one is not reported.
fn entry_connectors(
    board: &Board,
    rail: NetId,
    nets: &BTreeMap<ComponentId, BTreeSet<NetId>>,
    domains: &PowerDomainMap,
) -> Vec<ComponentId> {
    let mut seen = BTreeSet::from([rail]);
    let mut edge = vec![rail];
    let mut found = Vec::new();
    for _ in 0..=MAX_SERIES_PARTS {
        let mut next = Vec::new();
        for id in &edge {
            let Some(net) = board.net(*id) else { continue };
            for endpoint in &net.endpoints {
                let Some(part) = board.component(endpoint.component) else {
                    continue;
                };
                if matches!(part.kind.as_str(), "connector" | "jack" | "battery") {
                    found.push(part.id);
                } else if is_series_part(part) {
                    let through = series_path_nets(board, part, nets);
                    next.extend(
                        through
                            .into_iter()
                            .filter(|other| !is_ground(domains, *other) && seen.insert(*other)),
                    );
                }
            }
        }
        edge = next;
    }
    found
}

/// The two nets current can pass between through a series part. A transistor's
/// control pin is not part of that path: following all of its nets can mistake
/// a connector on the gate/base signal for a power-entry connector.
fn series_path_nets(
    board: &Board,
    component: &Component,
    nets: &BTreeMap<ComponentId, BTreeSet<NetId>>,
) -> BTreeSet<NetId> {
    let connected: BTreeSet<NetId> = if component.kind.as_str() == "transistor" {
        board
            .nets
            .iter()
            .filter(|net| {
                net.endpoints.iter().any(|endpoint| {
                    endpoint.component == component.id
                        && board
                            .pin(component.id, endpoint.pin)
                            .is_some_and(|pin| pin.electrical_type == ElectricalType::Passive)
                })
            })
            .map(|net| net.id)
            .collect()
    } else {
        nets.get(&component.id).cloned().unwrap_or_default()
    };
    if connected.len() == 2 {
        connected
    } else {
        BTreeSet::new()
    }
}

/// Everything on a rail a bulk capacitor could be there for: not another
/// capacitor, a divider resistor, a test point, a clamp or an indicator.
fn served_parts(
    board: &Board,
    rail: NetId,
    nets: &BTreeMap<ComponentId, BTreeSet<NetId>>,
) -> Vec<ComponentId> {
    board
        .components
        .iter()
        .filter(|part| !part.dnp)
        .filter(|part| {
            !matches!(
                part.kind.as_str(),
                "capacitor" | "resistor" | "testpoint" | "mounting_hole" | "diode" | "led"
            )
        })
        .filter(|part| nets.get(&part.id).is_some_and(|own| own.contains(&rail)))
        .map(|part| part.id)
        .collect()
}

fn nearest(
    here: Point,
    candidates: &[ComponentId],
    at: &BTreeMap<ComponentId, Point>,
) -> Option<(f64, ComponentId)> {
    candidates
        .iter()
        .filter_map(|id| {
            let there = at.get(id)?;
            let mm = nm_to_mm(there.x_nm - here.x_nm).hypot(nm_to_mm(there.y_nm - here.y_nm));
            Some((mm, *id))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// A capacitor's value in microfarads, when it is written in microfarads or
/// millifarads: nothing smaller is bulk storage.
fn microfarads(component: &Component) -> Option<f64> {
    let value = component.value.as_deref()?.trim();
    let value = value.strip_suffix(['F', 'f']).unwrap_or(value);
    if let Some(number) = value.strip_suffix(['u', 'U', '\u{b5}', '\u{3bc}']) {
        number.trim().parse().ok()
    } else {
        let number: f64 = value.strip_suffix('m')?.trim().parse().ok()?;
        Some(number * 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_geometry::{Layer, Rect, Rotation, mm_to_nm};
    use synth_place::ComponentPlacement;

    /// A 12 V input through a fuse, with a clamp and a bulk capacitor behind
    /// it, feeding a converter whose part id does not say it is one.
    const SUPPLY: &str = r#"board "supply" { layers 2
        power "VIN" 12v
        power "VIN_F" 12v
        power "+5V" 5v
        component J1: connector "header_1x2"
        component F1: fuse "mf_msmf110_33x"
        component D1: diode "smaj15a_tvs"
        component C1: capacitor "c_generic_1206" value "47uF"
        component C2: capacitor "c_generic_0603" value "100nF"
        component R1: resistor "r_generic_0603" value "100k"
        component J2: connector "header_1x2"
        component U1: regulator "lmr33640"
        component L1: inductor "l_bourns_srn6045ta_6r8m"
        component C3: capacitor "c_generic_1206" value "22uF"
        component U2: mcu "stm32g030f6p6"
        net "VIN" { J1.p1 F1.p1 }
        net "VIN_F" { F1.p2 D1.cathode C1.p1 C2.p1 U1.vin R1.p1 }
        net "SENSE" { R1.p2 J2.p1 }
        net "SW" { U1.sw L1.p1 }
        net "+5V" { L1.p2 C3.p1 U2.vdd }
        net "GND" { J1.p2 D1.anode C1.p2 C2.p2 C3.p2 U1.gnd U2.vss }
    }"#;

    fn supply() -> Board {
        supply_from(SUPPLY)
    }

    fn supply_from(source: &str) -> Board {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
        let file = "supply.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        synth_ir::lower(parse.ast.as_ref().expect("parses"), &registry, &file)
            .board
            .expect("lowers")
    }

    /// Everything at the input, except the parts `moved` puts elsewhere.
    fn placed(board: &Board, moved: &[(&str, f64, f64)]) -> Placement {
        let point = |x, y| Point::new(mm_to_nm(x), mm_to_nm(y));
        Placement {
            board_outline: Rect::new(point(0.0, 0.0), point(120.0, 120.0)),
            components: board
                .components
                .iter()
                .map(|part| {
                    let (x, y) = moved
                        .iter()
                        .find(|(refdes, _, _)| *refdes == part.refdes)
                        .map_or((10.0, 10.0), |(_, x, y)| (*x, *y));
                    ComponentPlacement {
                        id: part.id,
                        center: point(x, y),
                        rotation: Rotation::Zero,
                        layer: Layer::Top,
                    }
                })
                .collect(),
        }
    }

    fn codes(violations: &[Violation]) -> Vec<(&str, &str)> {
        violations
            .iter()
            .map(|v| (v.code.as_str(), v.components[0].as_str()))
            .collect()
    }

    #[test]
    fn a_clamp_far_from_the_connector_is_reported_through_the_fuse() {
        let board = supply();
        let found = check_power_placement(&board, &placed(&board, &[("D1", 90.0, 10.0)]));
        assert_eq!(codes(&found), [("W-SYNTH-DRC-034", "D1")], "{found:?}");
        assert!(found[0].message.contains("80.0 mm from J1"), "{found:?}");
    }

    #[test]
    fn a_sense_resistor_to_another_connector_is_not_the_way_in() {
        let board = supply();
        let far = placed(&board, &[("D1", 90.0, 10.0), ("J2", 88.0, 10.0)]);
        let found = check_power_placement(&board, &far);
        assert_eq!(codes(&found), [("W-SYNTH-DRC-034", "D1")], "{found:?}");
        assert!(found[0].message.contains("from J1"), "{found:?}");
    }

    #[test]
    fn a_mosfet_gate_connector_is_not_an_input_connector_for_the_clamp_rail() {
        let input = SUPPLY
            .replace(
                "component F1: fuse \"mf_msmf110_33x\"",
                "component F1: fuse \"mf_msmf110_33x\"\n        component Q1: transistor \"p_mosfet_si2301\"",
            )
            .replace(
                "net \"VIN_F\" { F1.p2 D1.cathode",
                "net \"VIN_PRE\" { F1.p2 Q1.s }\n        net \"VIN_F\" { Q1.d D1.cathode",
            )
            .replace(
                "net \"SENSE\" { R1.p2 J2.p1 }",
                "net \"SENSE\" { R1.p2 }\n        net \"GATE\" { Q1.g J2.p1 }",
            );
        let board = supply_from(&input);
        let far = placed(&board, &[("D1", 90.0, 10.0), ("J2", 88.0, 10.0)]);
        let found = check_power_placement(&board, &far);
        assert_eq!(codes(&found), [("W-SYNTH-DRC-034", "D1")], "{found:?}");
        assert!(found[0].message.contains("from J1"), "{found:?}");
    }

    #[test]
    fn a_bulk_capacitor_far_from_its_whole_rail_is_reported_and_a_small_one_is_not() {
        let board = supply();
        let far = placed(&board, &[("C1", 90.0, 10.0), ("C2", 90.0, 20.0)]);
        let found = check_power_placement(&board, &far);
        assert_eq!(codes(&found), [("W-SYNTH-DRC-035", "C1")], "{found:?}");
    }

    #[test]
    fn a_supply_laid_out_at_its_input_is_clean() {
        let board = supply();
        let found = check_power_placement(&board, &placed(&board, &[]));
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_converter_is_known_by_its_switching_pin() {
        let board = supply();
        let u1 = board.components.iter().find(|c| c.refdes == "U1");
        assert!(synth_place::roles::is_switching_converter(u1.expect("U1")));
    }

    fn routed(copper: &str) -> Vec<Violation> {
        let text = format!(
            "(kicad_pcb (version 20241229) (generator \"test\")\n  (net 0 \"\")\n  (net 1 \"SW\")\n{copper}\n)"
        );
        let pcb = PcbBoard::parse(&text).expect("board parses");
        check_switch_nodes(&supply(), &pcb)
    }

    #[test]
    fn a_switching_node_through_an_inner_layer_is_reported_once() {
        let found = routed(
            r#"(segment (start 0 0) (end 2 0) (width 2) (layer "F.Cu") (net 1))
               (via (at 2 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
               (segment (start 2 0) (end 5 0) (width 2) (layer "In2.Cu") (net 1))"#,
        );
        assert_eq!(codes(&found), [("W-SYNTH-DRC-036", "U1")], "{found:?}");
        assert!(found[0].message.contains("1 via(s)"), "{found:?}");
        assert!(found[0].message.contains("In2.Cu"), "{found:?}");
    }

    #[test]
    fn a_short_wide_switching_node_on_one_side_is_clean() {
        let found = routed(r#"(segment (start 0 0) (end 2 0) (width 2) (layer "F.Cu") (net 1))"#);
        assert!(found.is_empty(), "{found:?}");
    }
}
