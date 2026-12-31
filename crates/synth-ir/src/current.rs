// SPDX-License-Identifier: Apache-2.0

//! The current each power rail carries, from the parts on the board.
//!
//! A rail is any net that supplies power: one named or declared as a rail, or
//! any net with a power pin on it that is not a ground.
//!
//! A rail carries what the parts on it draw (each one's `max_current_ma`),
//! and what it passes on: through a regulator to the rails that regulator
//! makes, and through a part in series, such as a fuse, a diode or a ferrite,
//! to the rail on its other side. So a USB input feeding a fuse, then a 3.3 V
//! regulator, then a microcontroller carries the microcontroller's current on
//! every one of those rails.
//!
//! - A linear regulator takes from its input what it gives at its output. A
//!   switching one takes the same power, at its input's voltage and 85 %
//!   efficient: `I_in = I_out · V_out / (V_in · 0.85)`, when both voltages
//!   are known.
//! - A switching regulator's output is behind its inductor (or, in a boost, its
//!   diode): the rails one inductor or diode away from its pins.
//! - A part on two rails may draw its whole current from either, so each rail
//!   carries all of it: a worst case. A rail that feeds both carries it once,
//!   by the way that asks the most of that rail.
//! - A part whose `max_current_ma` is a rating, not a draw (a connector, a
//!   protection part, a zener), draws nothing; nor does a rail's own supply.
//!
//! What it does not know it leaves out: a part without `max_current_ma`, or a
//! load off the board behind a connector. So the figures are what the board is
//! known to carry, never more than its parts say.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Serialize;
use synth_registry::{ElectricalType, PinCapability};

use crate::board::{Board, ComponentId, NetId};
use crate::power_domains::{PowerDomainKind, infer_power_domains};

/// How efficient a switching regulator is assumed to be.
pub const SWITCHING_EFFICIENCY: f64 = 0.85;

/// The current a rail carries and what draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RailCurrent {
    pub ma: f64,
    /// Each part drawing through the rail, largest first: one on the rail by
    /// its reference, and one feeding another rail as `U2 for +3V3`.
    pub draws: Vec<(String, f64)>,
}

/// Current carried by each rail and the output rails identified for each
/// regulator, derived from one power-domain inference pass.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerTree {
    /// The calculated known current on each rail.
    pub currents: BTreeMap<NetId, RailCurrent>,
    /// Output rails made by each regulator component.
    pub regulator_outputs: BTreeMap<ComponentId, BTreeSet<NetId>>,
}

impl RailCurrent {
    /// The draws as words: `U1 300 mA, U2 for +3V3 450 mA`.
    #[must_use]
    pub fn described(&self) -> String {
        self.draws
            .iter()
            .map(|(who, ma)| format!("{who} {ma:.0} mA"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// A way current passes from one rail to another.
#[derive(Debug, Clone, Copy)]
struct Feed {
    part: ComponentId,
    to: NetId,
    /// Input current per ampere of output.
    ratio: f64,
}

/// The current every power rail carries, for the rails something is known to
/// draw from. Ground is not a rail: its current comes back through its pour.
#[must_use]
pub fn rail_currents(board: &Board) -> BTreeMap<NetId, RailCurrent> {
    power_tree(board).currents
}

/// Analyze rail current and regulator outputs together so consumers do not
/// independently infer the same power domains or regulator pin split.
#[must_use]
pub fn power_tree(board: &Board) -> PowerTree {
    let domains = infer_power_domains(board);
    let supplies: BTreeSet<NetId> = board
        .nets
        .iter()
        .filter(|net| is_supply(board, net, &domains))
        .map(|net| net.id)
        .collect();
    let rail = |net: NetId| supplies.contains(&net);
    let volts = |net: NetId| domains.get(net).and_then(PowerDomainKind::nominal_voltage);
    let nets_of = |component: ComponentId| -> Vec<(NetId, ElectricalType)> {
        let mut found = Vec::new();
        for net in &board.nets {
            for endpoint in net.endpoints.iter().filter(|e| e.component == component) {
                if let Some(pin) = board.pin(component, endpoint.pin) {
                    found.push((net.id, pin.electrical_type));
                }
            }
        }
        found
    };

    let mut loads: BTreeMap<NetId, Vec<(String, f64)>> = BTreeMap::new();
    let mut feeds: BTreeMap<NetId, Vec<Feed>> = BTreeMap::new();
    let mut series: Vec<(ComponentId, NetId, NetId)> = Vec::new();
    let mut sources: BTreeSet<NetId> = BTreeSet::new();
    let mut regulator_outputs = BTreeMap::new();
    for component in board.components.iter().filter(|c| !c.dnp) {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let pins = nets_of(component.id);
        let rails: BTreeSet<NetId> = pins
            .iter()
            .map(|(net, _)| *net)
            .filter(|net| rail(*net))
            .collect();
        let kind = part.kind.to_ascii_lowercase();
        if matches!(kind.as_str(), "connector" | "jack" | "battery") {
            sources.extend(rails.iter().copied());
            continue;
        }
        if kind == "regulator" || part_supplies_a_rail(part) {
            let outputs = regulator_output_nets_in_domains(board, component.id, &domains);
            regulator_outputs.insert(component.id, outputs.clone());
            regulated(
                component.id,
                part,
                &pins,
                &outputs,
                &rail,
                &volts,
                &mut feeds,
            );
            continue;
        }
        if let Some(draw) = draw_ma(part) {
            for &net in pins
                .iter()
                .filter(|(net, kind)| *kind == ElectricalType::PowerInput && rail(*net))
                .map(|(net, _)| net)
                .collect::<BTreeSet<_>>()
            {
                loads
                    .entry(net)
                    .or_default()
                    .push((component.refdes.clone(), draw));
            }
            continue;
        }
        if kind != "capacitor" && rails.len() == 2 {
            let mut both = rails.iter().copied();
            if let (Some(a), Some(b)) = (both.next(), both.next()) {
                series.push((component.id, a, b));
            }
        }
    }

    orient(series, &sources, &volts, &mut feeds);

    let mut found = BTreeMap::new();
    let mut parts = BTreeMap::new();
    for net in &board.nets {
        if rail(net.id) {
            carried(
                board,
                net.id,
                &loads,
                &feeds,
                &mut found,
                &mut parts,
                &mut BTreeSet::new(),
            );
        }
    }
    found.retain(|_, current: &mut RailCurrent| current.ma > 0.0);
    PowerTree {
        currents: found,
        regulator_outputs,
    }
}

/// The output rails made by a regulator instance, including a switching
/// regulator whose output is reached through its inductor or diode.
#[must_use]
pub fn regulator_output_nets(board: &Board, regulator: ComponentId) -> BTreeSet<NetId> {
    let domains = infer_power_domains(board);
    regulator_output_nets_in_domains(board, regulator, &domains)
}

fn regulator_output_nets_in_domains(
    board: &Board,
    regulator: ComponentId,
    domains: &crate::power_domains::PowerDomainMap,
) -> BTreeSet<NetId> {
    let Some(component) = board.component(regulator) else {
        return BTreeSet::new();
    };
    if component.part.is_none() {
        return BTreeSet::new();
    }
    let pins: Vec<_> = board
        .nets
        .iter()
        .flat_map(|net| {
            net.endpoints
                .iter()
                .filter(move |endpoint| endpoint.component == regulator)
                .filter_map(move |endpoint| {
                    board
                        .pin(regulator, endpoint.pin)
                        .map(|pin| (net.id, pin.electrical_type))
                })
        })
        .collect();
    let rail = |net: NetId| {
        board
            .net(net)
            .is_some_and(|net| is_supply(board, net, domains))
    };
    let inputs: BTreeSet<_> = pins
        .iter()
        .filter(|(_, kind)| *kind == ElectricalType::PowerInput)
        .map(|(net, _)| *net)
        .collect();
    let mut outputs: BTreeSet<_> = pins
        .iter()
        .filter(|(_, kind)| *kind == ElectricalType::PowerOutput)
        .map(|(net, _)| *net)
        .collect();
    if outputs.is_empty() {
        outputs = behind_a_coil(board, regulator, &rail);
    }
    outputs.retain(|net| !inputs.contains(net));
    outputs
}

/// How a regulator passes current from its input rails to its output rails.
fn regulated(
    regulator: ComponentId,
    part: &synth_registry::Part,
    pins: &[(NetId, ElectricalType)],
    outputs: &BTreeSet<NetId>,
    rail: &impl Fn(NetId) -> bool,
    volts: &impl Fn(NetId) -> Option<f64>,
    feeds: &mut BTreeMap<NetId, Vec<Feed>>,
) {
    let inputs: BTreeSet<NetId> = pins
        .iter()
        .filter(|(net, kind)| *kind == ElectricalType::PowerInput && rail(*net))
        .map(|(net, _)| *net)
        .collect();
    let switching = is_switching(part);
    for &input in &inputs {
        for &output in outputs
            .iter()
            .filter(|net| rail(**net) && !inputs.contains(net))
        {
            let ratio = match (switching, volts(input), volts(output)) {
                (true, Some(v_in), Some(v_out)) if v_in > 0.0 => {
                    v_out / (v_in * SWITCHING_EFFICIENCY)
                }
                _ => 1.0,
            };
            feeds.entry(input).or_default().push(Feed {
                part: regulator,
                to: output,
                ratio,
            });
        }
    }
}

/// Which way each part in series passes current: from the side nearer the
/// board's supply to the side further from it; when that does not tell, from
/// the higher voltage to the lower.
fn orient(
    series: Vec<(ComponentId, NetId, NetId)>,
    sources: &BTreeSet<NetId>,
    volts: &impl Fn(NetId) -> Option<f64>,
    feeds: &mut BTreeMap<NetId, Vec<Feed>>,
) {
    let depth = depths(sources, feeds, &series);
    for (part, a, b) in series {
        let (from, to) = match (depth.get(&a), depth.get(&b)) {
            (Some(da), Some(db)) if da < db => (a, b),
            (Some(da), Some(db)) if db < da => (b, a),
            _ => match (volts(a), volts(b)) {
                (Some(va), Some(vb)) if va > vb + 1e-9 => (a, b),
                (Some(va), Some(vb)) if vb > va + 1e-9 => (b, a),
                _ => continue,
            },
        };
        feeds.entry(from).or_default().push(Feed {
            part,
            to,
            ratio: 1.0,
        });
    }
}

/// Whether a net supplies power: a rail by its name or voltage, or any net a
/// power pin is on (an unnamed USB input is one). Never a ground: by its
/// domain, or by a pin named for it, since a regulator's ground pin is often a
/// power input.
fn is_supply(
    board: &Board,
    net: &crate::board::Net,
    domains: &crate::power_domains::PowerDomainMap,
) -> bool {
    let domain = domains.get(net.id);
    if domain.is_some_and(PowerDomainKind::is_ground) {
        return false;
    }
    let mut powered = domain.is_some_and(PowerDomainKind::is_rail);
    for endpoint in &net.endpoints {
        let Some(pin) = board.pin(endpoint.component, endpoint.pin) else {
            continue;
        };
        let name = pin.name.to_ascii_lowercase();
        if pin.electrical_type == ElectricalType::GroundReference
            || name.contains("gnd")
            || name.contains("vss")
        {
            return false;
        }
        powered |= matches!(
            pin.electrical_type,
            ElectricalType::PowerInput | ElectricalType::PowerOutput
        );
    }
    powered
}

/// What a part draws from its supply, when its `max_current_ma` is a draw.
#[must_use]
pub fn draw_ma(part: &synth_registry::Part) -> Option<f64> {
    if max_current_is_a_rating(part)
        || part_supplies_a_rail(part)
        || matches!(
            part.kind.as_str(),
            "connector" | "jack" | "test_point" | "mounting_hole" | "mechanical" | "fiducial"
        )
    {
        return None;
    }
    part.operating_conditions
        .as_ref()
        .and_then(|conditions| conditions.max_current_ma)
        .filter(|ma| *ma > 0.0)
}

/// Whether a regulator switches, so takes power rather than current from its
/// input: judged from its id and description.
fn is_switching(part: &synth_registry::Part) -> bool {
    let hay = format!(
        "{} {}",
        part.id.as_str(),
        part.description.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    [
        "buck",
        "boost",
        "switching",
        "step-down",
        "step-up",
        "dc-dc",
        "dc/dc",
    ]
    .iter()
    .any(|word| hay.contains(word))
}

/// The rails one inductor or diode away from a regulator's typed switch node.
fn behind_a_coil(
    board: &Board,
    regulator: ComponentId,
    rail: &impl Fn(NetId) -> bool,
) -> BTreeSet<NetId> {
    let typed_switch: BTreeSet<NetId> = board
        .nets
        .iter()
        .filter(|net| {
            net.endpoints.iter().any(|endpoint| {
                endpoint.component == regulator
                    && board
                        .pin(regulator, endpoint.pin)
                        .is_some_and(|pin| pin.capabilities.contains(&PinCapability::SwitchNode))
            })
        })
        .map(|net| net.id)
        .collect();
    // Older or imported manifests may not classify a switch pin. Fall back
    // only to non-input regulator pins; a ferrite on VIN can never become the
    // guessed output rail.
    let own = if typed_switch.is_empty() {
        board
            .nets
            .iter()
            .filter(|net| {
                net.endpoints.iter().any(|endpoint| {
                    endpoint.component == regulator
                        && board
                            .pin(regulator, endpoint.pin)
                            .is_some_and(|pin| pin.electrical_type != ElectricalType::PowerInput)
                })
            })
            .map(|net| net.id)
            .collect()
    } else {
        typed_switch
    };
    let mut found = BTreeSet::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if !matches!(
            part.kind.to_ascii_lowercase().as_str(),
            "inductor" | "diode"
        ) {
            continue;
        }
        let nets: BTreeSet<NetId> = board
            .nets
            .iter()
            .filter(|net| net.endpoints.iter().any(|e| e.component == component.id))
            .map(|net| net.id)
            .collect();
        if nets.len() == 2 && nets.iter().any(|net| own.contains(net) && !rail(*net)) {
            found.extend(
                nets.into_iter()
                    .filter(|net| rail(*net) && !own.contains(net)),
            );
        }
    }
    found
}

/// How many parts each rail is from where the board's power comes in.
fn depths(
    sources: &BTreeSet<NetId>,
    feeds: &BTreeMap<NetId, Vec<Feed>>,
    series: &[(ComponentId, NetId, NetId)],
) -> BTreeMap<NetId, usize> {
    let mut depth: BTreeMap<NetId, usize> = sources.iter().map(|net| (*net, 0)).collect();
    let mut todo: VecDeque<NetId> = sources.iter().copied().collect();
    while let Some(net) = todo.pop_front() {
        let next = depth[&net] + 1;
        let onward = feeds
            .get(&net)
            .into_iter()
            .flatten()
            .map(|feed| feed.to)
            .chain(series.iter().filter_map(|(_, a, b)| {
                if *a == net {
                    Some(*b)
                } else if *b == net {
                    Some(*a)
                } else {
                    None
                }
            }));
        for to in onward.collect::<Vec<_>>() {
            if let std::collections::btree_map::Entry::Vacant(entry) = depth.entry(to) {
                entry.insert(next);
                todo.push_back(to);
            }
        }
    }
    depth
}

/// What each part draws through `net`, by reference. Records the rail's total
/// in `found` and the parts behind it in `parts`.
fn carried(
    board: &Board,
    net: NetId,
    loads: &BTreeMap<NetId, Vec<(String, f64)>>,
    feeds: &BTreeMap<NetId, Vec<Feed>>,
    found: &mut BTreeMap<NetId, RailCurrent>,
    parts: &mut BTreeMap<NetId, BTreeMap<String, f64>>,
    on_the_way: &mut BTreeSet<NetId>,
) -> BTreeMap<String, f64> {
    if let Some(known) = parts.get(&net) {
        return known.clone();
    }
    // A loop of parts passes nothing more round it.
    if !on_the_way.insert(net) {
        return BTreeMap::new();
    }
    // Each part's largest draw and the way it takes. A part reached by several
    // ways still has one maximum, so the ways compete rather than add up.
    let mut largest: BTreeMap<String, (f64, String)> = loads
        .get(&net)
        .into_iter()
        .flatten()
        .map(|(who, ma)| (who.clone(), (*ma, who.clone())))
        .collect();
    for feed in feeds.get(&net).into_iter().flatten() {
        let onward = carried(board, feed.to, loads, feeds, found, parts, on_the_way);
        let part = board
            .component(feed.part)
            .map_or("?", |component| component.refdes.as_str());
        let rail = board.net(feed.to).map_or("?", |net| net.name.as_str());
        for (who, ma) in onward {
            let ma = ma * feed.ratio;
            if largest.get(&who).is_none_or(|(most, _)| ma > *most) {
                largest.insert(who, (ma, format!("{part} for {rail}")));
            }
        }
    }
    on_the_way.remove(&net);
    let mut by_way: BTreeMap<String, f64> = BTreeMap::new();
    for (ma, way) in largest.values() {
        *by_way.entry(way.clone()).or_default() += ma;
    }
    let mut draws: Vec<(String, f64)> = by_way.into_iter().collect();
    draws.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let ma = draws.iter().map(|(_, ma)| ma).sum();
    found.insert(net, RailCurrent { ma, draws });
    let through: BTreeMap<String, f64> = largest
        .into_iter()
        .map(|(who, (ma, _))| (who, ma))
        .collect();
    parts.insert(net, through.clone());
    through
}

/// True when `part` is a protection device — a TVS/ESD diode, a varistor, a
/// fuse, or a reverse-polarity / ideal-diode path.
///
/// A protection device passes surge current rather than drawing steady
/// current, so it is not a load (see the power budget check,
/// `E-SYNTH-POWER-010`) and is what satisfies the connector-protection rule.
#[must_use]
pub fn is_protection_part(part: &synth_registry::Part) -> bool {
    let hay = format!(
        "{} {} {}",
        part.id.as_str(),
        part.kind,
        part.description.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    part.kind.eq_ignore_ascii_case("protection")
        || hay.contains("esd")
        || hay.contains("tvs")
        || hay.contains("varistor")
        || hay.contains("fuse")
        || hay.contains("reverse")
        || hay.contains("schottky")
        || hay.contains("ideal diode")
}

/// Whether `part` is a ferrite bead. The registry files a bead under the kind
/// `inductor`, but it is a small filter in a supply line. It stores no energy
/// for a converter, so it never sits on a switching node.
#[must_use]
pub fn is_ferrite_bead(part: &synth_registry::Part) -> bool {
    // "Ferrite" alone also names the core of an ordinary inductor.
    let text = format!(
        "{} {}",
        part.id.as_str(),
        part.description.as_deref().unwrap_or("")
    );
    let text = text.to_ascii_lowercase().replace(['_', '-'], " ");
    part.kind.eq_ignore_ascii_case("ferrite") || text.contains("ferrite bead")
}

/// Whether a rail member's `max_current_ma` is a rating rather than a draw, so
/// it is not counted as load on the rail.
///
/// - A protection device's figure is its clamping/surge rating: a TVS on a rail
///   idles at microamps and only conducts during a surge. Counting it charges
///   the regulator a full amp for a part that draws nothing, and the "fix" for
///   a failing budget would be to drop the protection.
/// - A connector's figure is its contact rating: a header idles at nothing, and
///   an off-board load behind it is unknown to the compiler. Counting it charged
///   an 800 mA LDO 3 A for an SWD header (`header_1x5`) whose VTref pin sits on
///   the 3.3 V rail.
/// - A zener's figure is its rating too: as a clamp on a signal or a rail it
///   idles at leakage. Counting it charged a power hub's 3.3 V rail 150 mA for
///   every sense-line clamp.
#[must_use]
pub fn max_current_is_a_rating(part: &synth_registry::Part) -> bool {
    is_protection_part(part) || part.kind.eq_ignore_ascii_case("connector") || is_zener_part(part)
}

/// Whether a part is a zener diode, judged from its id and description the way
/// [`is_protection_part`] judges protection parts.
#[must_use]
pub fn is_zener_part(part: &synth_registry::Part) -> bool {
    part.kind.eq_ignore_ascii_case("diode")
        && format!(
            "{} {}",
            part.id.as_str(),
            part.description.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase()
        .contains("zener")
}

/// Whether this part supplies a rail other components may draw from, so that
/// `max_current_ma` is a budget to spend rather than a draw to count.
///
/// The field means opposite things depending on the part: on a regulator or a
/// charger it is what the device can deliver, and on everything else it is
/// what the device itself consumes. The power budget check once read it as a budget
/// for any part that had one and a `power_output` pin somewhere. Correcting
/// the CH340G's `v3` to match the stock symbol therefore made it a 20 mA
/// regulator -- that pin is its internal LDO's decoupling tap, there to be
/// decoupled rather than loaded -- and
/// `pass__power_004_sufficient_decoupling` reported two overruns on a board
/// that is fine.
#[must_use]
pub fn part_supplies_a_rail(part: &synth_registry::Part) -> bool {
    let Some(oc) = part.operating_conditions.as_ref() else {
        return false;
    };
    let Some(_max_ma) = oc.max_current_ma else {
        return false;
    };
    // An explicit answer wins over inference.
    if let Some(budget) = oc.power_budget
        && !budget
    {
        return false;
    }
    // Otherwise a part supplies a rail when it has a power_output pin,
    // preserving the previous generic behaviour for any supply kind.
    part.pins
        .iter()
        .any(|p| p.electrical_type == synth_registry::ElectricalType::PowerOutput)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(source: &str) -> Board {
        let file = "current.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        let ast = parse.ast.as_ref().expect("parse");
        let registry = synth_registry::load_dir(std::path::Path::new("../../registry/parts"))
            .expect("registry");
        let loader = crate::FsImportLoader {
            root: std::path::PathBuf::from("../.."),
        };
        let resolved = crate::resolve_imports(ast, &loader, &file);
        crate::lower(&resolved.program, &registry, &file)
            .board
            .expect("board")
    }

    fn carried(board: &Board, name: &str) -> Option<RailCurrent> {
        let net = board.nets.iter().find(|net| net.name == name)?.id;
        rail_currents(board).remove(&net)
    }

    #[test]
    fn a_rail_carries_what_is_drawn_behind_it() {
        let board = board(
            r#"board "chain" { layers 2
                component J1: connector "micro_usb_b"
                component F1: fuse "polyfuse_1r5a"
                component U1: regulator "ams1117_3v3"
                component U2: mcu "stm32f103c8"
                component U3: mcu "stm32g030f6p6"
                net "VBUS" { J1.vbus F1.p1 }
                net "+5V" { F1.p2 U1.vin }
                net "+3V3" { U1.vout U2.vdd U2.vdd_2 U2.vdd_3 U2.vdda U3.vdd }
                net "GND" { J1.gnd U1.gnd U2.vss U2.vss_2 U2.vss_3 U2.vssa U3.vss }
            }"#,
        );
        let rail = carried(&board, "+3V3").expect("+3V3 carries current");
        assert!((rail.ma - 250.0).abs() < 1e-6, "{rail:?}");
        assert_eq!(rail.described(), "U2 150 mA, U3 100 mA");
        // The linear regulator takes what it gives, through the fuse too.
        let input = carried(&board, "+5V").expect("+5V");
        assert!((input.ma - 250.0).abs() < 1e-6, "{input:?}");
        assert_eq!(input.described(), "U1 for +3V3 250 mA");
        let usb = carried(&board, "VBUS").expect("VBUS");
        assert_eq!(usb.described(), "F1 for +5V 250 mA");
        assert!(carried(&board, "GND").is_none(), "ground is not a rail");
    }

    #[test]
    fn a_switching_regulator_takes_power_rather_than_current() {
        let board = board(
            r#"board "buck" { layers 2
                component J1: connector "micro_usb_b"
                component U1: regulator "mp2307_buck"
                component L1: inductor "l_power_10uh_6045"
                component U2: mcu "stm32f103c8"
                power "+12V" 12v
                power "+5V" 5v
                net "+12V" { J1.vbus U1.in }
                net "SW" { U1.sw L1.p1 }
                net "+5V" { L1.p2 U2.vdd }
                net "GND" { J1.gnd U1.gnd U2.vss }
            }"#,
        );
        let output = carried(&board, "+5V").expect("+5V");
        assert!((output.ma - 150.0).abs() < 1e-6, "{output:?}");
        let input = carried(&board, "+12V").expect("+12V");
        let expected = 150.0 * 5.0 / (12.0 * SWITCHING_EFFICIENCY);
        assert!((input.ma - expected).abs() < 1e-6, "{input:?}");
        assert!(
            input.described().starts_with("U1 for +5V 74 mA"),
            "{input:?}"
        );
    }

    #[test]
    fn a_switching_regulator_without_a_typed_switch_node_keeps_its_output_rail() {
        let mut board = board(
            r#"board "buck" { layers 2
                component J1: connector "micro_usb_b"
                component U1: regulator "mp2307_buck"
                component L1: inductor "l_power_10uh_6045"
                component U2: mcu "stm32f103c8"
                power "+12V" 12v
                power "+5V" 5v
                net "+12V" { J1.vbus U1.in }
                net "SW" { U1.sw L1.p1 }
                net "+5V" { L1.p2 U2.vdd }
                net "GND" { J1.gnd U1.gnd U2.vss }
            }"#,
        );
        let regulator = board
            .components
            .iter_mut()
            .find(|component| component.refdes == "U1")
            .expect("regulator exists");
        let switch_pin = regulator
            .part
            .as_mut()
            .expect("regulator part")
            .pins
            .iter_mut()
            .find(|pin| pin.name == "sw")
            .expect("switch pin exists");
        switch_pin.capabilities.clear();

        let output = carried(&board, "+5V").expect("fallback preserves output rail");
        assert!((output.ma - 150.0).abs() < 1e-6, "{output:?}");
    }

    /// The microcontroller has one 150 mA maximum. Its analogue supply comes
    /// off the same rail through a ferrite, so the rail must not carry it twice.
    #[test]
    fn a_part_on_two_rails_is_counted_once_where_they_meet() {
        let board = board(
            r#"board "analogue" { layers 2
                component J1: connector "micro_usb_b"
                component U1: regulator "ams1117_3v3"
                component FB1: inductor "ferrite_bead_0603"
                component U2: mcu "stm32f103c8"
                component U3: mcu "stm32g030f6p6"
                power "+3V3" 3.3v
                power "+3V3A" 3.3v
                net "VBUS" { J1.vbus U1.vin }
                net "+3V3" { U1.vout U2.vdd FB1.p1 }
                net "+3V3A" { FB1.p2 U2.vdda U3.vdd }
                net "GND" { J1.gnd U1.gnd U2.vss U2.vssa U3.vss }
            }"#,
        );
        let analogue = carried(&board, "+3V3A").expect("+3V3A");
        assert_eq!(analogue.described(), "U2 150 mA, U3 100 mA");
        let shared = carried(&board, "+3V3").expect("+3V3");
        assert_eq!(shared.described(), "U2 150 mA, FB1 for +3V3A 100 mA");
        let input = carried(&board, "VBUS").expect("VBUS");
        assert!((input.ma - 250.0).abs() < 1e-6, "{input:?}");
    }

    #[test]
    fn a_part_whose_current_is_unknown_adds_nothing() {
        let board = board(
            r#"board "unknown" { layers 2
                component J1: connector "micro_usb_b"
                component C1: capacitor "c_generic_0603" value "10uF"
                net "VBUS" { J1.vbus C1.p1 }
                net "GND" { J1.gnd C1.p2 }
            }"#,
        );
        assert!(rail_currents(&board).is_empty());
    }
}
