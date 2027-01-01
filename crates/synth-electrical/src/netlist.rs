// SPDX-License-Identifier: Apache-2.0

//! Rule-based checks of a design's netlist and its parts' registry entries.
//!
//! Nothing here is invented. A figure a check needs that is not in the design
//! or in a part's registry entry makes the check `unknown`, and the check says
//! which figure is missing. Every computed check gives its value, limit,
//! margin and unit, the assumptions it rests on, and where its rule and its
//! part data come from.
//!
//! The house rules are stated in each check:
//!
//! - a regulator carries at most 80 % of its rated output current;
//! - a class II ceramic (X5R, X7R) works at most at 50 % of its rated
//!   voltage, a class I one (C0G, NP0) at most at 80 %;
//! - a resistor dissipates at most 50 % of its rated power;
//! - a linear regulator's heat, `(Vin - Vout) x Iload`, stays inside the
//!   registry's `max_power_mw` (the registry has no junction limit).
//!
//! A net's voltage is the one the source declares (`power "+3V3" 3.3v`).
//! Ground is a net at 0 V, one named GND, AGND, DGND, PGND, SGND, VSS or 0V
//! (with an optional `_suffix`), a declared ground domain, or a net a part's
//! ground-reference pin is on.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::json;
use synth_ir::Board;
use synth_registry::{ElectricalType, OperatingConditions, RequiredDecoupling};

use crate::report::{
    Category, Check, Datasheet, PartPower, PowerBudget, RailBudget, State, Subject,
};
use crate::values;

const CURRENT_DERATING: f64 = 0.8;
const CLASS_II: f64 = 0.5;
const CLASS_I: f64 = 0.8;
const RESISTOR_DERATING: f64 = 0.5;
const AMBIENT_C: f64 = 40.0;

/// Parts that pass no DC current from a rail.
const INERT: &[&str] = &[
    "capacitor",
    "testpoint",
    "test_point",
    "mounting_hole",
    "fiducial",
    "antenna",
];
/// Parts that are not integrated circuits, so have no power pins to decouple.
const NOT_IC: &[&str] = &[
    "resistor",
    "capacitor",
    "inductor",
    "ferrite",
    "connector",
    "jack",
    "diode",
    "led",
    "fuse",
    "testpoint",
    "test_point",
    "mounting_hole",
    "fiducial",
    "transistor",
    "mosfet",
    "crystal",
    "switch",
    "antenna",
    "buzzer",
    "filter",
    "battery",
    "mechanical",
];

const BUDGET_SOURCE: &str =
    "Synth's rule-based estimate from the design's netlist and the registry entries of its parts";

/// The checks this module makes, as `(category, title)`.
pub const CHECKS: &[(Category, &str)] = &[
    (Category::Power, "Regulator load current"),
    (Category::Power, "Regulator input voltage"),
    (Category::Power, "Reverse-polarity protection"),
    (Category::Power, "Decoupling"),
    (Category::Derating, "Regulator heat"),
    (Category::Derating, "Ceramic capacitor voltage"),
    (Category::Derating, "Ceramic capacitor DC bias"),
    (Category::Derating, "Resistor power"),
    (Category::Signal, "ESD protection"),
];

/// The rule each check applies, in words.
pub fn rule(check: &str) -> String {
    match check {
        "Regulator load current" => format!(
            "House rule: a regulator's load is at most {} of its rated output current.",
            pct(CURRENT_DERATING)
        ),
        "Regulator input voltage" => {
            "A regulator's input rail is inside the registry's min_voltage_v to max_voltage_v."
                .to_string()
        }
        "Reverse-polarity protection" => "House rule: a supply input connector has a series diode, a P-channel MOSFET, an ideal-diode controller, or a fuse with a TVS behind it.".to_string(),
        "Decoupling" => "Every IC power pin has a capacitor to ground on its net, and as many as its registry entry requires.".to_string(),
        "Regulator heat" => "A linear regulator dissipates (Vin - Vout) x Iload, at most its package limit, the registry's max_power_mw.".to_string(),
        "Ceramic capacitor voltage" => format!(
            "House rule: a class II ceramic (X5R, X7R) works at most at {} of its rated voltage, a class I one (C0G, NP0) at most at {}.",
            pct(CLASS_II),
            pct(CLASS_I)
        ),
        "Ceramic capacitor DC bias" => "A class II ceramic loses capacitance under DC bias; how much needs the part's DC-bias curve.".to_string(),
        "Resistor power" => format!(
            "House rule: a resistor dissipates at most {} of its rated power. P = V^2 / R, or I^2 R.",
            pct(RESISTOR_DERATING)
        ),
        "ESD protection" => "Every pin of an external connector has a TVS or ESD part on its net, or behind one series fuse, ferrite or resistor.".to_string(),
        _ => String::new(),
    }
}

// --- The model --------------------------------------------------------------

#[derive(Debug)]
struct PinInfo {
    index: usize,
    name: String,
    etype: ElectricalType,
}

#[derive(Debug)]
struct PartInfo<'a> {
    /// Index into `Model::parts`.
    idx: usize,
    refdes: String,
    kind: String,
    part_id: Option<String>,
    mpn: Option<String>,
    description: String,
    oc: Option<&'a OperatingConditions>,
    pins: Vec<PinInfo>,
    decoupling: &'a [RequiredDecoupling],
    datasheet_url: Option<String>,
    datasheet_revision: Option<String>,
    value: Option<String>,
    /// Property names in lower case: `voltage`, `dielectric`, `power`.
    properties: BTreeMap<String, String>,
    dnp: bool,
}

#[derive(Debug)]
struct NetInfo {
    index: usize,
    name: String,
    volts: Option<f64>,
    ground: bool,
    /// The voltage is Synth's inference, not the source's declaration.
    inferred: bool,
    /// `(part index, pin index)`.
    members: Vec<(usize, usize)>,
}

/// A design's netlist, read for the checks.
#[derive(Debug)]
pub struct Model<'a> {
    parts: Vec<PartInfo<'a>>,
    nets: Vec<NetInfo>,
    pin_net: HashMap<(usize, usize), usize>,
    placement: BTreeMap<String, (f64, f64)>,
}

#[derive(Debug, Clone, Default)]
struct Ctx {
    seen: BTreeSet<usize>,
    fed: bool,
}

type Known = Result<f64, Vec<String>>;

enum Other {
    None,
    One(usize),
    Many,
}

struct Chain {
    amps: f64,
    resistor: usize,
    diode: usize,
    vf: f64,
}

/// Two resistors in series between two declared voltages, meeting at a net
/// where nothing else draws DC current.
struct Divider {
    amps: f64,
    /// The two resistors and the far net of each.
    legs: [(usize, usize); 2],
    ohms: f64,
}

struct LinearHeat {
    watts: f64,
    vin: f64,
    vout: f64,
    amps: f64,
}

/// What the checks found and the board's power budget.
#[derive(Debug)]
pub struct Analysis {
    pub checks: Vec<Check>,
    pub power_budget: PowerBudget,
}

impl<'a> Model<'a> {
    /// Read a board. `placement` maps a reference to its `(x, y)` on the
    /// placed board, in millimetres, when the board has been placed.
    #[allow(clippy::too_many_lines)] // one pass over the netlist, field by field
    pub fn new(board: &'a Board, placement: BTreeMap<String, (f64, f64)>) -> Self {
        let mut by_id = HashMap::new();
        let mut parts = Vec::new();
        for component in &board.components {
            let part = component.part.as_ref();
            let idx = parts.len();
            by_id.insert(component.id, idx);
            let provenance = part.and_then(|p| p.provenance.as_ref());
            parts.push(PartInfo {
                idx,
                refdes: component.refdes.clone(),
                kind: if component.kind.is_empty() {
                    part.map_or_else(String::new, |p| p.kind.to_ascii_lowercase())
                } else {
                    component.kind.to_ascii_lowercase()
                },
                part_id: part.map(|p| p.id.as_str().to_string()),
                mpn: part.and_then(|p| p.mpn.clone()).filter(|m| !m.is_empty()),
                description: part.and_then(|p| p.description.clone()).unwrap_or_default(),
                oc: part.and_then(|p| p.operating_conditions.as_ref()),
                pins: part.map_or_else(Vec::new, |p| {
                    p.pins
                        .iter()
                        .enumerate()
                        .map(|(index, pin)| PinInfo {
                            index,
                            name: pin.name.clone(),
                            etype: pin.electrical_type,
                        })
                        .collect()
                }),
                decoupling: part.map_or(&[], |p| p.required_decoupling.as_slice()),
                datasheet_url: provenance.and_then(|p| p.datasheet_url.clone()),
                datasheet_revision: provenance.and_then(|p| p.datasheet_revision.clone()),
                value: component.value.clone().filter(|v| !v.is_empty()),
                properties: component
                    .properties
                    .iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
                    .collect(),
                dnp: component.dnp,
            });
        }
        let domains: BTreeSet<String> = board
            .ground_domains
            .iter()
            .map(|d| d.net.to_ascii_lowercase())
            .collect();
        let inferred_domains = synth_ir::power_domains::infer_power_domains(board);
        let mut nets = Vec::new();
        for (index, net) in board.nets.iter().enumerate() {
            let members: Vec<(usize, usize)> = net
                .endpoints
                .iter()
                .filter_map(|e| {
                    let p = *by_id.get(&e.component)?;
                    let pin = e.pin.0 as usize;
                    (pin < parts[p].pins.len()).then_some((p, pin))
                })
                .collect();
            let declared = net.voltage.map(synth_ir::Voltage::to_v);
            let ground = declared == Some(0.0)
                || ground_name(&net.name)
                || domains.contains(&net.name.to_ascii_lowercase())
                || members.iter().any(|&(p, pin)| {
                    let pin = &parts[p].pins[pin];
                    pin.etype == ElectricalType::GroundReference || ground_pin_name(&pin.name)
                });
            // An undeclared rail takes the voltage Synth infers for it (from
            // its name, a regulator's output pin or a USB VBUS pin); the
            // checks that use it say so.
            let rail = match inferred_domains.get(net.id) {
                Some(synth_ir::power_domains::PowerDomainKind::Rail { nominal_v, .. })
                    if declared.is_none() && !ground =>
                {
                    Some(*nominal_v)
                }
                _ => None,
            };
            nets.push(NetInfo {
                index,
                name: net.name.clone(),
                volts: if ground && declared.is_none() {
                    Some(0.0)
                } else {
                    declared.or(rail)
                },
                ground,
                inferred: rail.is_some(),
                members,
            });
        }
        let mut pin_net = HashMap::new();
        for net in &nets {
            for &member in &net.members {
                pin_net.insert(member, net.index);
            }
        }
        Self {
            parts,
            nets,
            pin_net,
            placement,
        }
    }

    // --- Walking the netlist --------------------------------------------

    fn sorted_parts(&self) -> Vec<&PartInfo<'a>> {
        let mut parts: Vec<_> = self.parts.iter().collect();
        parts.sort_by(|a, b| a.refdes.cmp(&b.refdes));
        parts
    }

    fn net_of(&self, part: usize, pin: usize) -> Option<&NetInfo> {
        self.pin_net.get(&(part, pin)).map(|&n| &self.nets[n])
    }

    /// The pins of a part with the net each is on, leaving out what is
    /// unconnected.
    fn pin_nets(&self, part: usize) -> Vec<(&PinInfo, &NetInfo)> {
        self.parts[part]
            .pins
            .iter()
            .filter_map(|pin| self.net_of(part, pin.index).map(|net| (pin, net)))
            .collect()
    }

    fn members(&self, net: usize) -> Vec<(&PartInfo<'a>, &PinInfo)> {
        self.nets[net]
            .members
            .iter()
            .map(|&(p, pin)| (&self.parts[p], &self.parts[p].pins[pin]))
            .collect()
    }

    fn uniq_members(&self, net: usize) -> Vec<(&PartInfo<'a>, &PinInfo)> {
        let mut seen = BTreeSet::new();
        self.members(net)
            .into_iter()
            .filter(|(part, _)| seen.insert(part.idx))
            .collect()
    }

    fn other_net(&self, part: usize, net: usize) -> Other {
        match self.pin_nets(part).as_slice() {
            [(_, a), (_, b)] => Other::One(if a.index == net { b.index } else { a.index }),
            [_] => Other::None,
            _ => Other::Many,
        }
    }

    fn ground(&self, net: usize) -> bool {
        self.nets[net].ground
    }

    fn fixed(&self, net: usize) -> bool {
        self.nets[net].volts.is_some()
    }

    fn volts(&self, net: usize) -> f64 {
        self.nets[net].volts.unwrap_or(0.0)
    }

    fn has_ground(&self) -> bool {
        self.nets.iter().any(|n| n.ground)
    }

    // --- Currents -------------------------------------------------------

    fn walk(&self, net: usize, ctx: &Ctx) -> (Known, BTreeSet<usize>) {
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &(p, pin) in &self.nets[net].members {
            groups.entry(p).or_default().push(pin);
        }
        let mut seen = ctx.seen.clone();
        let mut results = Vec::new();
        for (p, pins) in groups {
            let pin = self.supply_pin(p, &pins);
            if seen.contains(&p) {
                results.push(Ok(0.0));
                continue;
            }
            seen.insert(p);
            let (result, after) = self.takes(
                net,
                p,
                pin,
                &Ctx {
                    seen: seen.clone(),
                    fed: ctx.fed,
                },
            );
            seen = after;
            results.push(result);
        }
        (total(results), seen)
    }

    /// Of a part's pins on a net, the one it takes power through.
    fn supply_pin(&self, part: usize, pins: &[usize]) -> usize {
        let p = &self.parts[part];
        pins.iter()
            .copied()
            .find(|&i| p.pins[i].etype == ElectricalType::PowerInput)
            .or_else(|| pins.iter().copied().find(|&i| power_name(&p.pins[i].name)))
            .unwrap_or(pins[0])
    }

    fn takes(&self, net: usize, part: usize, pin: usize, ctx: &Ctx) -> (Known, BTreeSet<usize>) {
        let p = &self.parts[part];
        if p.dnp || INERT.contains(&p.kind.as_str()) {
            (Ok(0.0), ctx.seen.clone())
        } else if series(p) {
            self.series_draw(net, part, ctx)
        } else if p.kind == "resistor" {
            (self.resistor_draw(net, part), ctx.seen.clone())
        } else if p.kind == "regulator" {
            self.regulator_draw(part, pin, ctx)
        } else if p.kind == "connector" || p.kind == "jack" {
            (self.connector_draw(net, part, ctx), ctx.seen.clone())
        } else if !NOT_IC.contains(&p.kind.as_str()) {
            (ic_draw(p, &p.pins[pin]), ctx.seen.clone())
        } else {
            (
                Err(vec![format!(
                    "{}: the current through it depends on the circuit around it",
                    p.refdes
                )]),
                ctx.seen.clone(),
            )
        }
    }

    fn resistor_draw(&self, net: usize, part: usize) -> Known {
        let p = &self.parts[part];
        let ohms = resistance(p)?;
        match self.other_net(part, net) {
            Other::None => Ok(0.0),
            Other::One(other) => {
                if self.fixed(net) && self.fixed(other) {
                    Ok(((self.volts(net) - self.volts(other)) / ohms).max(0.0))
                } else if let Some(chain) = self.chain(other) {
                    Ok(chain.amps)
                } else if let Some(d) = self
                    .divider(other)
                    .filter(|d| d.legs.iter().any(|l| l.0 == part))
                {
                    let far = d.legs.iter().find(|l| l.0 != part).map_or(net, |l| l.1);
                    Ok(((self.volts(net) - self.volts(far)) / d.ohms).max(0.0))
                } else {
                    let open = if self.fixed(net) { other } else { net };
                    Err(vec![format!(
                        "{}: it is on {}, which has no declared voltage",
                        p.refdes, self.nets[open].name
                    )])
                }
            }
            Other::Many => Err(vec![format!(
                "{}: it has more than two connected pins",
                p.refdes
            )]),
        }
    }

    fn regulator_draw(&self, part: usize, pin: usize, ctx: &Ctx) -> (Known, BTreeSet<usize>) {
        let p = &self.parts[part];
        if p.pins[pin].etype != ElectricalType::PowerInput {
            (Ok(0.0), ctx.seen.clone())
        } else if linear(p) || load_switch(p) {
            self.output_walk(part, ctx)
        } else if switching(p) {
            (
                Err(vec![format!(
                    "{} ({}): a switching regulator's input current needs its efficiency, which is not in the registry",
                    p.refdes,
                    name(p)
                )]),
                ctx.seen.clone(),
            )
        } else {
            (
                Err(vec![format!(
                    "{} ({}): what it draws is not in the registry",
                    p.refdes,
                    name(p)
                )]),
                ctx.seen.clone(),
            )
        }
    }

    fn outputs(&self, part: usize) -> Vec<usize> {
        let mut outputs = Vec::new();
        for (pin, net) in self.pin_nets(part) {
            if pin.etype == ElectricalType::PowerOutput
                && !net.ground
                && !outputs.contains(&net.index)
            {
                outputs.push(net.index);
            }
        }
        outputs
    }

    fn output_current(&self, part: usize) -> Known {
        let ctx = Ctx {
            seen: BTreeSet::from([part]),
            fed: true,
        };
        self.output_walk(part, &ctx).0
    }

    fn output_walk(&self, part: usize, ctx: &Ctx) -> (Known, BTreeSet<usize>) {
        let outputs = self.outputs(part);
        if outputs.is_empty() {
            return (
                Err(vec![format!(
                    "{}: none of its pins is a power output",
                    self.parts[part].refdes
                )]),
                ctx.seen.clone(),
            );
        }
        let mut seen = ctx.seen.clone();
        let mut results = Vec::new();
        for net in outputs {
            let (result, after) = self.walk(
                net,
                &Ctx {
                    seen: seen.clone(),
                    fed: true,
                },
            );
            seen = after;
            results.push(result);
        }
        (total(results), seen)
    }

    fn connector_draw(&self, net: usize, part: usize, ctx: &Ctx) -> Known {
        if ctx.fed || self.driven(net) {
            Err(vec![format!(
                "{}: what is drawn through it off the board is not known",
                self.parts[part].refdes
            )])
        } else {
            Ok(0.0)
        }
    }

    /// A fuse, ferrite, inductor or 0 ohm link passes on what the far side
    /// draws, unless the far side feeds it.
    fn series_draw(&self, net: usize, part: usize, ctx: &Ctx) -> (Known, BTreeSet<usize>) {
        match self.other_net(part, net) {
            Other::One(other) if !self.producing(other) => self.walk(
                other,
                &Ctx {
                    seen: ctx.seen.clone(),
                    fed: true,
                },
            ),
            _ => (Ok(0.0), ctx.seen.clone()),
        }
    }

    /// A rail driven on the board: by a regulator's output, or through the
    /// inductor of a switching regulator.
    fn driven(&self, net: usize) -> bool {
        self.members(net).iter().any(|(part, pin)| {
            (pin.etype == ElectricalType::PowerOutput && part.kind != "connector")
                || (series(part)
                    && matches!(self.other_net(part.idx, net), Other::One(o) if self.producing(o)))
        })
    }

    /// Something on the net that makes power: a regulator's output or switch
    /// pin.
    fn producing(&self, net: usize) -> bool {
        self.members(net).iter().any(|(part, pin)| {
            (pin.etype == ElectricalType::PowerOutput && part.kind != "connector")
                || (part.kind == "regulator" && pin.etype != ElectricalType::PowerInput)
        })
    }

    /// A resistor and a diode in series between two declared voltages,
    /// meeting at `mid`: an indicator LED and its resistor.
    fn chain(&self, mid: usize) -> Option<Chain> {
        let members = self.uniq_members(mid);
        let [(a, a_pin), (b, b_pin)] = members.as_slice() else {
            return None;
        };
        let (r, (d, d_pin)) = if a.kind == "resistor" && diode(b) {
            (*a, (*b, *b_pin))
        } else if b.kind == "resistor" && diode(a) {
            (*b, (*a, *a_pin))
        } else {
            return None;
        };
        let ohms = resistance(r).ok()?;
        let vf = d.oc.and_then(|oc| oc.forward_voltage_v)?;
        let Other::One(r_far) = self.other_net(r.idx, mid) else {
            return None;
        };
        let Other::One(d_far) = self.other_net(d.idx, mid) else {
            return None;
        };
        if !(self.fixed(r_far) && self.fixed(d_far)) {
            return None;
        }
        let amps = if d_pin.name.eq_ignore_ascii_case("anode") {
            (self.volts(r_far) - vf - self.volts(d_far)) / ohms
        } else {
            (self.volts(d_far) - vf - self.volts(r_far)) / ohms
        };
        Some(Chain {
            amps: amps.max(0.0),
            resistor: r.idx,
            diode: d.idx,
            vf,
        })
    }

    /// Two resistors between declared voltages meeting at `mid`, when the
    /// only other parts on `mid` are capacitors and high-impedance inputs.
    fn divider(&self, mid: usize) -> Option<Divider> {
        let mut resistors = Vec::new();
        for (part, pin) in self.uniq_members(mid) {
            if part.dnp || part.kind == "capacitor" {
                continue;
            }
            if part.kind == "resistor" {
                resistors.push(part.idx);
                continue;
            }
            let high_z = matches!(pin.etype, ElectricalType::Input | ElectricalType::Analog)
                && !NOT_IC.contains(&part.kind.as_str());
            if !high_z {
                return None;
            }
        }
        let [a, b] = resistors[..] else {
            return None;
        };
        let (Other::One(fa), Other::One(fb)) = (self.other_net(a, mid), self.other_net(b, mid))
        else {
            return None;
        };
        if !(self.fixed(fa) && self.fixed(fb)) || fa == mid || fb == mid {
            return None;
        }
        let ohms = resistance(&self.parts[a]).ok()? + resistance(&self.parts[b]).ok()?;
        Some(Divider {
            amps: (self.volts(fa) - self.volts(fb)).abs() / ohms,
            legs: [(a, fa), (b, fb)],
            ohms,
        })
    }

    fn draw(&self, net: usize) -> Known {
        let ctx = Ctx {
            seen: BTreeSet::new(),
            fed: self.driven(net),
        };
        self.walk(net, &ctx).0
    }

    // --- What each part dissipates ----------------------------------------

    fn heat(&self, part: usize) -> Result<(f64, Option<String>), Vec<String>> {
        let p = &self.parts[part];
        if p.dnp || INERT.contains(&p.kind.as_str()) || p.kind == "connector" || p.kind == "jack" {
            Ok((0.0, None))
        } else if zero_ohm(p) {
            Ok((0.0, Some("a 0 ohm link".to_string())))
        } else if p.kind == "resistor" {
            self.resistor_power(part)
                .map(|(w, how)| (w, Some(how)))
                .map_err(|why| vec![why])
        } else if p.kind == "regulator" {
            let heat = self.linear_heat(part)?;
            Ok((
                heat.watts,
                Some(format!(
                    "({} - {}) V x {} mA",
                    fmt(heat.vin),
                    fmt(heat.vout),
                    fmt(heat.amps * 1000.0)
                )),
            ))
        } else if diode(p) {
            self.diode_heat(part)
        } else if !NOT_IC.contains(&p.kind.as_str()) && supply_current(p).is_some() {
            self.ic_heat(part)
        } else if !NOT_IC.contains(&p.kind.as_str()) {
            Err(vec![no_supply_current(p)])
        } else {
            Err(vec![format!(
                "{} ({}): what it dissipates is not in the registry",
                p.refdes,
                name(p)
            )])
        }
    }

    /// `P = V^2 / R` across two declared voltages, or `I^2 R` in an LED's
    /// chain.
    fn resistor_power(&self, part: usize) -> Result<(f64, String), String> {
        let p = &self.parts[part];
        let ohms = resistance(p).map_err(|mut why| why.remove(0))?;
        match self.pin_nets(part).as_slice() {
            [(_, a), (_, b)] => {
                if a.volts.is_some() && b.volts.is_some() {
                    let volts = (self.volts(a.index) - self.volts(b.index)).abs();
                    Ok((
                        volts * volts / ohms,
                        format!(
                            "{} V across {}, between {} and {}",
                            fmt(volts),
                            fmt_ohms(ohms),
                            a.name,
                            b.name
                        ),
                    ))
                } else if let Some(chain) = [a.index, b.index]
                    .into_iter()
                    .find_map(|n| self.chain(n).filter(|c| c.resistor == part))
                {
                    Ok((
                        chain.amps * chain.amps * ohms,
                        format!(
                            "{} mA through it and {} (forward voltage {} V, from the registry)",
                            fmt(chain.amps * 1000.0),
                            self.parts[chain.diode].refdes,
                            fmt(chain.vf)
                        ),
                    ))
                } else if let Some(d) = [a.index, b.index].into_iter().find_map(|n| {
                    self.divider(n)
                        .filter(|d| d.legs.iter().any(|l| l.0 == part))
                }) {
                    let other = d.legs.iter().find(|l| l.0 != part).map_or(part, |l| l.0);
                    Ok((
                        d.amps * d.amps * ohms,
                        format!(
                            "{} mA through it and {} in series between {} and {}; nothing else on their middle net draws DC current (inputs are taken as high impedance)",
                            fmt(d.amps * 1000.0),
                            self.parts[other].refdes,
                            self.nets[d.legs[0].1].name,
                            self.nets[d.legs[1].1].name
                        ),
                    ))
                } else {
                    let open = if a.volts.is_some() { b } else { a };
                    Err(format!(
                        "{}: the voltage across it depends on {}, which has no declared voltage",
                        p.refdes, open.name
                    ))
                }
            }
            [_] => Ok((0.0, "one end is not connected".to_string())),
            _ => Err(format!("{}: it does not have two connected pins", p.refdes)),
        }
    }

    fn diode_heat(&self, part: usize) -> Result<(f64, Option<String>), Vec<String>> {
        let p = &self.parts[part];
        let chain = self
            .pin_nets(part)
            .iter()
            .find_map(|(_, net)| self.chain(net.index).filter(|c| c.diode == part));
        match chain {
            Some(chain) => Ok((
                chain.vf * chain.amps,
                Some(format!(
                    "{} mA at its {} V forward voltage (registry)",
                    fmt(chain.amps * 1000.0),
                    fmt(chain.vf)
                )),
            )),
            None => Err(vec![format!(
                "{} ({}): the current through it is not known",
                p.refdes,
                name(p)
            )]),
        }
    }

    fn ic_heat(&self, part: usize) -> Result<(f64, Option<String>), Vec<String>> {
        let p = &self.parts[part];
        let mut supplies = Vec::new();
        for (pin, net) in self.pin_nets(part) {
            if power_in(pin) && net.volts.is_some() && !net.ground && !supplies.contains(&net.index)
            {
                supplies.push(net.index);
            }
        }
        match (supplies.as_slice(), supply_current(p)) {
            ([net], Some(amps)) => {
                let volts = self.volts(*net);
                Ok((
                    volts * amps,
                    Some(format!(
                        "{} mA (max_current_ma, the registry's worst-case draw) at {} V",
                        fmt(amps * 1000.0),
                        fmt(volts)
                    )),
                ))
            }
            _ => Err(vec![format!(
                "{}: it is not on exactly one declared supply rail",
                p.refdes
            )]),
        }
    }

    fn rail_on(&self, part: usize, etype: ElectricalType) -> Option<usize> {
        self.pin_nets(part)
            .into_iter()
            .find(|(pin, net)| pin.etype == etype && !net.ground)
            .map(|(_, net)| net.index)
    }

    /// A linear regulator's input and output, the current it gives, and its
    /// heat.
    fn linear_heat(&self, part: usize) -> Result<LinearHeat, Vec<String>> {
        let p = &self.parts[part];
        let vin = self.rail_on(part, ElectricalType::PowerInput);
        let vout = self.rail_on(part, ElectricalType::PowerOutput);
        if switching(p) {
            return Err(vec![format!(
                "{} ({}): a switching regulator's heat needs its efficiency at the load, which is not in the registry",
                p.refdes,
                name(p)
            )]);
        }
        if !linear(p) {
            return Err(vec![format!(
                "{} ({}): its registry entry does not say it is a linear regulator, and Synth estimates the heat of linear regulators only",
                p.refdes,
                name(p)
            )]);
        }
        let (Some(vin), Some(vout)) = (
            vin.filter(|&n| self.fixed(n)),
            vout.filter(|&n| self.fixed(n)),
        ) else {
            return Err(vec![format!(
                "{}: its input or output is not on a rail with a declared voltage",
                p.refdes
            )]);
        };
        let amps = self.output_current(part)?;
        let (vin, vout) = (self.volts(vin), self.volts(vout));
        Ok(LinearHeat {
            watts: (vin - vout).max(0.0) * amps,
            vin,
            vout,
            amps,
        })
    }

    // --- The power budget -----------------------------------------------

    fn budget(&self) -> PowerBudget {
        let heats: Vec<_> = self
            .sorted_parts()
            .into_iter()
            .map(|p| (p, self.heat(p.idx)))
            .collect();
        let mut missing = Vec::new();
        let mut parts = Vec::new();
        let mut known_w = 0.0;
        for (part, heat) in &heats {
            match heat {
                Err(why) => missing.extend(why.iter().cloned()),
                Ok((watts, how)) if *watts > 0.0 => {
                    known_w += watts;
                    parts.push(PartPower {
                        refdes: part.refdes.clone(),
                        power_w: round6(*watts),
                        how: how.clone().unwrap_or_default(),
                    });
                }
                Ok(_) => {}
            }
        }
        dedup(&mut missing);
        let rails = self
            .nets
            .iter()
            .filter(|net| net.volts.is_some_and(|v| v > 0.0))
            .map(|net| {
                let volts = net.volts.unwrap_or(0.0);
                match self.draw(net.index) {
                    Ok(amps) => RailBudget {
                        net: net.name.clone(),
                        volts,
                        current_a: Some(round6(amps)),
                        power_w: Some(round6(amps * volts)),
                        missing: Vec::new(),
                    },
                    Err(why) => RailBudget {
                        net: net.name.clone(),
                        volts,
                        current_a: None,
                        power_w: None,
                        missing: why,
                    },
                }
            })
            .collect();
        PowerBudget {
            total_w: missing.is_empty().then(|| round6(known_w)),
            known_w: round6(known_w),
            rails,
            parts,
            source: BUDGET_SOURCE.to_string(),
            missing,
            assumptions: vec![
                "What each part dissipates on the board, at the declared rail voltages.".to_string(),
                "Capacitors, connectors, test points and holes dissipate nothing; logic pins tied to a rail draw nothing.".to_string(),
                "A linear regulator's own quiescent current is not in the registry and is left out.".to_string(),
                "An IC draws its registry max_current_ma, a worst case, not a typical figure.".to_string(),
            ],
        }
    }

    // --- The checks -----------------------------------------------------

    /// Every check and the power budget.
    pub fn analyse(&self) -> Analysis {
        let regulators: Vec<usize> = self
            .sorted_parts()
            .into_iter()
            .filter(|p| p.kind == "regulator" && !p.dnp)
            .map(|p| p.idx)
            .collect();
        let mut checks = Vec::new();
        checks.extend(regulators.iter().map(|&r| self.regulator_current(r)));
        checks.extend(regulators.iter().filter_map(|&r| self.regulator_input(r)));
        checks.extend(self.polarity());
        checks.extend(self.decoupling());
        checks.extend(regulators.iter().map(|&r| self.regulator_heat(r)));
        checks.extend(self.capacitor_voltage());
        checks.extend(self.dc_bias());
        checks.extend(self.resistor_power_checks());
        checks.extend(self.esd());
        for check in &mut checks {
            self.note_inferred(check);
        }
        Analysis {
            checks,
            power_budget: self.budget(),
        }
    }

    /// Name every inferred rail voltage a part's check rests on.
    fn note_inferred(&self, check: &mut Check) {
        let Some(refdes) = check.subject.component.as_deref() else {
            return;
        };
        let Some(part) = self.parts.iter().find(|p| p.refdes == refdes) else {
            return;
        };
        let mut named = BTreeSet::new();
        for (_, net) in self.pin_nets(part.idx) {
            if net.inferred && named.insert(net.index) {
                check.assumptions.push(format!(
                    "{} is taken at {} V, which Synth infers from its name, a regulator's output pin or a USB VBUS pin; declare it (power \"{}\" {}v) to be sure.",
                    net.name,
                    fmt(net.volts.unwrap_or(0.0)),
                    net.name,
                    fmt(net.volts.unwrap_or(0.0))
                ));
            }
        }
    }

    fn check(category: Category, title: &str, part: &PartInfo<'_>, state: State) -> Check {
        let mut check = Check::new(
            format!("design:{}:{}", slug(title), part.refdes),
            category,
            title,
            state,
            rule(title),
        );
        check.subject = Subject::component(&part.refdes);
        check
    }

    fn regulator_current(&self, part: usize) -> Check {
        let p = &self.parts[part];
        let title = "Regulator load current";
        let rated = p.oc.and_then(|oc| oc.max_current_ma);
        let load = self.output_current(part);
        let mut check = Self::check(Category::Power, title, p, State::Unknown);
        check.source.datasheet =
            rated.map(|r| datasheet(p, "max_current_ma", &format!("{} mA", fmt(r))));
        check.assumptions = vec![
            "The load is what the parts on its outputs draw, at the declared rail voltages."
                .to_string(),
            format!(
                "Derating used: {} of the rated current (house rule).",
                pct(CURRENT_DERATING)
            ),
        ];
        match (load, rated) {
            (Ok(amps), Some(rated)) => {
                let limit = CURRENT_DERATING * rated / 1000.0;
                set_upper(&mut check, amps, limit, "A");
                check.inputs = inputs(&[
                    ("load_a", json!(round6(amps))),
                    ("rated_ma", json!(rated)),
                    ("derating", json!(CURRENT_DERATING)),
                ]);
                check.detail = format!(
                    "{} gives {} mA against {} mA, {} of its {} mA rating.",
                    p.refdes,
                    fmt(amps * 1000.0),
                    fmt(limit * 1000.0),
                    pct(CURRENT_DERATING),
                    fmt(rated)
                );
            }
            (Ok(amps), None) => {
                check.value = Some(round6(amps));
                check.unit = Some("A".to_string());
                check.inputs = inputs(&[("load_a", json!(round6(amps)))]);
                check.missing = vec![format!(
                    "{} ({}): add its rated output current (max_current_ma) to the registry",
                    p.refdes,
                    name(p)
                )];
                check.detail = format!(
                    "{} ({}) has no rated output current (max_current_ma) in the registry.",
                    p.refdes,
                    name(p)
                );
            }
            (Err(why), _) => {
                check.detail = format!(
                    "The load on {} is not known: {}.",
                    p.refdes,
                    listed(&why, "; ")
                );
                check.missing = why;
            }
        }
        check
    }

    /// The input rail against the regulator's registry input range.
    fn regulator_input(&self, part: usize) -> Option<Check> {
        let p = &self.parts[part];
        let title = "Regulator input voltage";
        let vin = self.rail_on(part, ElectricalType::PowerInput)?;
        let mut check = Self::check(Category::Power, title, p, State::Unknown);
        let min = p.oc.and_then(|oc| oc.min_voltage_v);
        let max = p.oc.and_then(|oc| oc.max_voltage_v);
        check.subject.net = Some(self.nets[vin].name.clone());
        check.assumptions = vec![
            "The input is the declared voltage of its rail; ripple and transients are not included."
                .to_string(),
        ];
        if !self.fixed(vin) {
            check.missing = vec![format!(
                "declare the voltage of {} (power \"{}\" <volts>)",
                self.nets[vin].name, self.nets[vin].name
            )];
            check.detail = format!(
                "{} is fed from {}, which has no declared voltage.",
                p.refdes, self.nets[vin].name
            );
            return Some(check);
        }
        let v = self.volts(vin);
        check.inputs = inputs(&[
            ("vin_v", json!(v)),
            ("min_voltage_v", json!(min)),
            ("max_voltage_v", json!(max)),
        ]);
        let Some(max) = max else {
            check.value = Some(v);
            check.unit = Some("V".to_string());
            check.missing = vec![format!(
                "{} ({}): add its maximum input voltage (max_voltage_v) to the registry",
                p.refdes,
                name(p)
            )];
            check.detail = format!(
                "{} is fed {} V, but its maximum input voltage is not in the registry.",
                p.refdes,
                fmt(v)
            );
            return Some(check);
        };
        check.source.datasheet = Some(datasheet(p, "max_voltage_v", &format!("{} V", fmt(max))));
        set_upper(&mut check, v, max, "V");
        if let Some(min) = min
            && v < min
        {
            check.state = State::Fail;
            check.limit = Some(min);
            check.margin = Some(round6(v - min));
            check.detail = format!(
                "{} is fed {} V, below its {} V minimum input (min_voltage_v).",
                p.refdes,
                fmt(v),
                fmt(min)
            );
            return Some(check);
        }
        check.detail = format!(
            "{} is fed {} V from {}, against its {} V maximum{}.",
            p.refdes,
            fmt(v),
            self.nets[vin].name,
            fmt(max),
            min.map_or_else(String::new, |m| format!(" and {} V minimum", fmt(m)))
        );
        Some(check)
    }

    fn regulator_heat(&self, part: usize) -> Check {
        let p = &self.parts[part];
        let title = "Regulator heat";
        let theta = p.oc.and_then(|oc| oc.thermal_resistance_c_per_w);
        let pmax = p.oc.and_then(|oc| oc.max_power_mw).filter(|&m| m > 0.0);
        let mut check = Self::check(Category::Derating, title, p, State::Unknown);
        check.source.datasheet =
            pmax.map(|m| datasheet(p, "max_power_mw", &format!("{} mW", fmt(m))));
        check.assumptions = vec![
            format!(
                "Ambient {AMBIENT_C} C (house rule); the Case studio checks the board inside its case."
            ),
            "The regulator's quiescent current is not in the registry and is left out.".to_string(),
        ];
        if let Some(theta) = theta {
            check.assumptions.push(format!(
                "theta-JA is {} C/W, but no junction limit is in the registry, so the registry's power limit is used. The ambient that limit holds at is not in the registry.",
                fmt(theta)
            ));
        }
        match self.linear_heat(part) {
            Ok(heat) => {
                check.inputs = inputs(&[
                    ("vin_v", json!(heat.vin)),
                    ("vout_v", json!(heat.vout)),
                    ("load_a", json!(round6(heat.amps))),
                    ("theta_ja_c_per_w", json!(theta)),
                ]);
                if let Some(limit_mw) = pmax {
                    let limit = limit_mw / 1000.0;
                    set_upper(&mut check, heat.watts, limit, "W");
                    let rise = theta.map_or_else(String::new, |t| {
                        format!(
                            " At {} C/W the junction rises {} C.",
                            fmt(t),
                            fmt(heat.watts * t)
                        )
                    });
                    check.detail = format!(
                        "({} - {}) V x {} mA = {} W, against {} W from the registry's {} mW power limit.{rise}",
                        fmt(heat.vin),
                        fmt(heat.vout),
                        fmt(heat.amps * 1000.0),
                        fmt(heat.watts),
                        fmt(limit),
                        fmt(limit_mw)
                    );
                } else {
                    check.value = Some(round6(heat.watts));
                    check.unit = Some("W".to_string());
                    check.missing = vec![format!(
                        "{} ({}): add its power limit (max_power_mw) to the registry",
                        p.refdes,
                        name(p)
                    )];
                    check.detail = format!(
                        "{} ({}) dissipates {} W, but its power limit (max_power_mw) is not in the registry.",
                        p.refdes,
                        name(p),
                        fmt(heat.watts)
                    );
                }
            }
            Err(why) => {
                check.detail = format!("Not computed: {}.", listed(&why, "; "));
                check.missing = why;
            }
        }
        check
    }

    fn capacitor_voltage(&self) -> Vec<Check> {
        let title = "Ceramic capacitor voltage";
        let mut out = Vec::new();
        for p in self.sorted_parts() {
            if !ceramic(p) || p.dnp {
                continue;
            }
            let nets = self.pin_nets(p.idx);
            let [(_, a), (_, b)] = nets.as_slice() else {
                continue;
            };
            let class_i = class_i(p);
            let factor = if class_i { CLASS_I } else { CLASS_II };
            let rating = capacitor_rating(p);
            let mut check = Self::check(Category::Derating, title, p, State::Unknown);
            check.assumptions = vec![
                format!(
                    "Class {} ceramic{}; derating used: {} of the rated voltage (house rule).",
                    if class_i { "I" } else { "II" },
                    p.properties.get("dielectric").map_or_else(
                        || ", from the registry description".to_string(),
                        |d| format!(" ({d} in the source)")
                    ),
                    pct(factor)
                ),
                "The working voltage is the steady difference of the declared rail voltages; ripple and transients are not included.".to_string(),
            ];
            if let Some((_, from, sheet)) = &rating {
                check
                    .assumptions
                    .push(format!("The rating is from {from}."));
                check.source.datasheet.clone_from(sheet);
            }
            if a.volts.is_none() || b.volts.is_none() {
                let open = if a.volts.is_none() { a } else { b };
                check.missing = vec![format!(
                    "declare the voltage of {} (power \"{}\" <volts>)",
                    open.name, open.name
                )];
                check.detail = format!(
                    "{} is on {}, which has no declared voltage, so its working voltage is not known.",
                    p.refdes, open.name
                );
                out.push(check);
                continue;
            }
            let working = (self.volts(a.index) - self.volts(b.index)).abs();
            match rating {
                None => {
                    check.value = Some(round6(working));
                    check.unit = Some("V".to_string());
                    check.inputs = inputs(&[("working_v", json!(round6(working)))]);
                    let needed = working / factor;
                    check.missing = vec![format!(
                        "{}: state its voltage rating in the source, such as voltage \"{}V\"",
                        p.refdes,
                        fmt(rating_for(needed))
                    )];
                    check.detail = format!(
                        "{} works at {} V, but its voltage rating is not stated: give it one in the source. At {} derating it needs at least {} V, such as voltage \"{}V\".",
                        p.refdes,
                        fmt(working),
                        pct(factor),
                        fmt(needed),
                        fmt(rating_for(needed))
                    );
                }
                Some((rating, _, _)) => {
                    let limit = factor * rating;
                    set_upper(&mut check, working, limit, "V");
                    check.inputs = inputs(&[
                        ("working_v", json!(round6(working))),
                        ("rated_v", json!(rating)),
                        ("derating", json!(factor)),
                    ]);
                    check.detail = format!(
                        "{} works at {} V against {} V, {} of its {} V rating.",
                        p.refdes,
                        fmt(working),
                        fmt(limit),
                        pct(factor),
                        fmt(rating)
                    );
                }
            }
            out.push(check);
        }
        out
    }

    fn dc_bias(&self) -> Vec<Check> {
        let biased: Vec<String> = self
            .sorted_parts()
            .into_iter()
            .filter(|p| ceramic(p) && !p.dnp && !class_i(p))
            .map(|p| p.refdes.clone())
            .collect();
        if biased.is_empty() {
            return Vec::new();
        }
        let title = "Ceramic capacitor DC bias";
        let mut check = Check::new(
            "design:ceramic-capacitor-dc-bias",
            Category::Derating,
            title,
            State::Unknown,
            rule(title),
        );
        check.subject.components.clone_from(&biased);
        check.detail = format!(
            "No DC-bias curve for {} is in the registry, so the capacitance they keep at their working voltage is not known.",
            listed(&biased, ", ")
        );
        check.missing = vec![
            "the registry has no DC-bias curve for these parts: check the capacitance at the working voltage in each datasheet".to_string(),
        ];
        check.assumptions = vec![
            "Class II ceramics (X5R, X7R) lose capacitance with DC bias; class I (C0G) do not."
                .to_string(),
        ];
        vec![check]
    }

    fn resistor_power_checks(&self) -> Vec<Check> {
        let title = "Resistor power";
        let mut out = Vec::new();
        let mut open: Vec<(String, String)> = Vec::new();
        for p in self.sorted_parts() {
            // A 0 ohm link is a jumper: no resistance to dissipate in.
            if p.kind != "resistor" || p.dnp || zero_ohm(p) {
                continue;
            }
            match self.resistor_power(p.idx) {
                Ok((_, how)) if how == "one end is not connected" => {}
                Ok((watts, how)) => {
                    let rating = p.properties.get("power").and_then(|v| values::power(v));
                    let mut check = Self::check(Category::Derating, title, p, State::Unknown);
                    check.value = Some(round6(watts));
                    check.unit = Some("W".to_string());
                    check.assumptions = vec![
                        format!("{how}."),
                        format!(
                            "Derating used: {} of the rated power (house rule).",
                            pct(RESISTOR_DERATING)
                        ),
                    ];
                    check.inputs = inputs(&[("power_w", json!(round6(watts)))]);
                    if let Some(rating) = rating {
                        check.assumptions.push(format!(
                            "The rating is from the source (power_rating \"{}\").",
                            p.properties.get("power").map_or("", String::as_str)
                        ));
                        let limit = RESISTOR_DERATING * rating;
                        set_upper(&mut check, watts, limit, "W");
                        check.inputs.insert("rated_w".to_string(), json!(rating));
                        check.detail = format!(
                            "{} dissipates {} mW against {} mW, {} of its {} mW rating.",
                            p.refdes,
                            fmt(watts * 1000.0),
                            fmt(limit * 1000.0),
                            pct(RESISTOR_DERATING),
                            fmt(rating * 1000.0)
                        );
                    } else {
                        check.missing = vec![format!(
                            "{}: state its power rating in the source, such as power_rating \"0.1W\"",
                            p.refdes
                        )];
                        check.detail = format!(
                            "{} dissipates {} mW, but its power rating is not stated, and a resistor's rating is not in the registry: give it one in the source, such as power_rating \"0.1W\".",
                            p.refdes,
                            fmt(watts * 1000.0)
                        );
                    }
                    out.push(check);
                }
                Err(why) => open.push((p.refdes.clone(), why)),
            }
        }
        if !open.is_empty() {
            let mut check = Check::new(
                "design:resistor-power:not-computable",
                Category::Derating,
                title,
                State::Unknown,
                rule(title),
            );
            check.subject.components = open.iter().map(|(r, _)| r.clone()).collect();
            let why: Vec<String> = open.iter().map(|(_, w)| w.clone()).collect();
            check.detail = format!("Not computed: {}.", listed(&why, "; "));
            check.missing = why;
            check.assumptions = vec![
                "Only resistors between declared voltages, or in an LED's chain, are computed."
                    .to_string(),
            ];
            out.push(check);
        }
        out
    }

    fn connectors(&self) -> Vec<&PartInfo<'a>> {
        self.sorted_parts()
            .into_iter()
            .filter(|p| (p.kind == "connector" || p.kind == "jack") && !p.dnp)
            .collect()
    }

    /// The non-ground nets a part's pins are on, in pin order, each once.
    fn signal_nets(&self, part: usize) -> Vec<(&PinInfo, usize)> {
        let mut seen = BTreeSet::new();
        self.pin_nets(part)
            .into_iter()
            .filter(|(_, net)| !net.ground && seen.insert(net.index))
            .map(|(pin, net)| (pin, net.index))
            .collect()
    }

    /// The nets one series part away: through a fuse or ferrite, and, when
    /// asked, a resistor or a diode.
    fn behind(&self, net: usize, resistor: bool, diode_too: bool) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (part, _) in self.members(net) {
            if part.dnp {
                continue;
            }
            let wanted = series(part)
                || (resistor && part.kind == "resistor")
                || (diode_too && part.kind == "diode");
            if !wanted {
                continue;
            }
            if let Other::One(other) = self.other_net(part.idx, net) {
                out.push((part.idx, other));
            }
        }
        out
    }

    /// The TVS or ESD parts that clamp `net` to ground.
    fn clamps(&self, net: usize) -> Vec<usize> {
        self.uniq_members(net)
            .into_iter()
            .filter(|(part, _)| {
                tvs(part)
                    && !part.dnp
                    && self
                        .pin_nets(part.idx)
                        .iter()
                        .any(|(_, other)| other.index != net && other.ground)
            })
            .map(|(part, _)| part.idx)
            .collect()
    }

    fn protector(&self, net: usize) -> Option<String> {
        if let Some(&first) = self.clamps(net).first() {
            return Some(self.parts[first].refdes.clone());
        }
        // Behind one series part, never onto ground: a resistor to ground is a
        // pull-down, and every TVS has a pin on ground.
        self.behind(net, true, false)
            .into_iter()
            .find_map(|(series_part, other)| {
                if self.ground(other) {
                    return None;
                }
                self.clamps(other).first().map(|&tvs| {
                    format!(
                        "{} behind {}",
                        self.parts[tvs].refdes, self.parts[series_part].refdes
                    )
                })
            })
    }

    /// Behind a blocking diode, or two series parts in: a TVS there is named,
    /// not trusted.
    fn farther_protector(&self, net: usize) -> Option<String> {
        let step = |at: usize| -> Vec<(usize, usize)> {
            self.behind(at, true, true)
                .into_iter()
                .filter(|&(part, other)| {
                    (self.parts[part].kind != "diode" || blocking_diode(&self.parts[part]))
                        && !self.ground(other)
                })
                .collect()
        };
        step(net).into_iter().find_map(|(first, middle)| {
            if let Some(&tvs) = self.clamps(middle).first() {
                return Some(format!(
                    "{} behind {}",
                    self.parts[tvs].refdes, self.parts[first].refdes
                ));
            }
            step(middle).into_iter().find_map(|(second, other)| {
                let tvs = self.clamps(other);
                (second != first && !tvs.is_empty()).then(|| {
                    format!(
                        "{} behind {} and {}",
                        self.parts[tvs[0]].refdes,
                        self.parts[first].refdes,
                        self.parts[second].refdes
                    )
                })
            })
        })
    }

    fn esd(&self) -> Vec<Check> {
        let title = "ESD protection";
        let mut out = Vec::new();
        for part in self.connectors() {
            let nets: Vec<usize> = self
                .signal_nets(part.idx)
                .into_iter()
                .map(|(_, n)| n)
                .collect();
            if nets.is_empty() {
                continue;
            }
            let mut by = Vec::new();
            let mut further = Vec::new();
            let mut open = Vec::new();
            for &net in &nets {
                if let Some(how) = self.protector(net) {
                    by.push(format!("{} ({how})", self.nets[net].name));
                } else if let Some(how) = self.farther_protector(net) {
                    further.push(format!("{} ({how})", self.nets[net].name));
                } else {
                    open.push(self.nets[net].name.clone());
                }
            }
            let state = if !open.is_empty() {
                State::Fail
            } else if !further.is_empty() {
                State::Unknown
            } else {
                State::Pass
            };
            let mut check = Self::check(Category::Signal, title, part, state);
            let unprotected = count(open.len());
            check.value = Some(unprotected);
            check.limit = Some(0.0);
            check.margin = Some(0.0 - unprotected);
            check.unit = Some("unprotected nets".to_string());
            check.inputs = inputs(&[
                (
                    "nets",
                    json!(
                        nets.iter()
                            .map(|&n| self.nets[n].name.clone())
                            .collect::<Vec<_>>()
                    ),
                ),
                ("protected", json!(by)),
            ]);
            let protected = if by.is_empty() {
                String::new()
            } else {
                format!(" Protected: {}.", by.join(", "))
            };
            check.detail = if open.is_empty() && further.is_empty() {
                format!(
                    "Every net on {} has a TVS or ESD part: {}.",
                    part.refdes,
                    by.join(", ")
                )
            } else if open.is_empty() {
                check.missing = vec![format!(
                    "judge it: confirm the parts before the TVS on {} carry the ESD strike",
                    further.join(", ")
                )];
                format!(
                    "{} on {}: the TVS is behind a diode or further in than one series part. Check that the parts before it carry the strike.{protected}",
                    further.join(", "),
                    part.refdes
                )
            } else {
                format!(
                    "{} on {} {} no TVS or ESD part.{protected}",
                    listed(&open, ", "),
                    part.refdes,
                    if open.len() == 1 { "has" } else { "have" }
                )
            };
            check.source.standard = Some(
                "IEC 61000-4-2 (system-level ESD), which this rule only screens for".to_string(),
            );
            check.assumptions = vec![
                "Every connector is taken to leave the board.".to_string(),
                "Ground pins are not checked. A part counts as TVS or ESD when its registry entry says so and it is between the net and ground.".to_string(),
                "Whether the part's clamping and rating meet an IEC 61000-4-2 level is not checked.".to_string(),
            ];
            out.push(check);
        }
        out
    }

    fn polarity(&self) -> Vec<Check> {
        let title = "Reverse-polarity protection";
        let mut out = Vec::new();
        for part in self.connectors() {
            let mut judged: Vec<(usize, Option<String>)> = Vec::new();
            for (pin, net) in self.signal_nets(part.idx) {
                let how = self.guard(net);
                if (how.is_some() || self.supply_input(pin, net))
                    && !judged.iter().any(|(n, _)| *n == net)
                {
                    judged.push((net, how));
                }
            }
            if judged.is_empty() {
                continue;
            }
            let guarded: Vec<String> = judged
                .iter()
                .filter_map(|(net, how)| {
                    how.as_ref()
                        .map(|how| format!("{}, protected by {how}", self.nets[*net].name))
                })
                .collect();
            let open: Vec<String> = judged
                .iter()
                .filter(|(_, how)| how.is_none())
                .map(|(net, _)| self.nets[*net].name.clone())
                .collect();
            let state = if open.is_empty() {
                State::Pass
            } else {
                State::Fail
            };
            let mut check = Self::check(Category::Power, title, part, state);
            let n = count(open.len());
            check.value = Some(n);
            check.limit = Some(0.0);
            check.margin = Some(0.0 - n);
            check.unit = Some("unprotected supply nets".to_string());
            check.inputs = inputs(&[(
                "supply_nets",
                json!(
                    judged
                        .iter()
                        .map(|(n, _)| self.nets[*n].name.clone())
                        .collect::<Vec<_>>()
                ),
            )]);
            check.detail = if open.is_empty() {
                format!("{} brings in {}.", part.refdes, guarded.join("; "))
            } else {
                format!(
                    "{} brings in {} with no series diode, P-channel MOSFET, ideal-diode controller or fuse with a TVS behind it.{}",
                    part.refdes,
                    listed(&open, ", "),
                    if guarded.is_empty() {
                        String::new()
                    } else {
                        format!(" Protected: {}.", guarded.join("; "))
                    }
                )
            };
            check.assumptions = vec![
                "A connector is a supply input when a pin is on a declared rail, a regulator's input or a power pin, directly or through a fuse, and the board does not drive that rail itself.".to_string(),
                "The protection part's ratings against the reversed supply are not checked.".to_string(),
            ];
            out.push(check);
        }
        out
    }

    fn supply_input(&self, pin: &PinInfo, net: usize) -> bool {
        self.supply(pin, net)
            && !self.driven(net)
            && !self
                .behind(net, false, false)
                .iter()
                .any(|&(_, other)| self.driven(other))
    }

    fn supply(&self, pin: &PinInfo, net: usize) -> bool {
        matches!(
            pin.etype,
            ElectricalType::PowerInput | ElectricalType::PowerOutput
        ) || self.supplying(net)
    }

    fn feeds(&self, net: usize) -> bool {
        self.nets[net].volts.is_some_and(|v| v > 0.0)
            || self.members(net).iter().any(|(part, pin)| {
                part.kind == "regulator" && pin.etype == ElectricalType::PowerInput
            })
    }

    /// A net that, directly or through a fuse, is a rail or feeds a regulator.
    fn supplying(&self, net: usize) -> bool {
        self.feeds(net)
            || self
                .behind(net, false, false)
                .iter()
                .any(|&(_, other)| self.feeds(other))
    }

    /// What stops a reversed supply on this net: in the path, or behind its
    /// fuse.
    fn guard(&self, net: usize) -> Option<String> {
        let mut here = vec![(None, net)];
        here.extend(
            self.behind(net, false, false)
                .into_iter()
                .map(|(p, o)| (Some(p), o)),
        );
        here.into_iter().find_map(|(fuse, at)| {
            self.members(at).into_iter().find_map(|(part, pin)| {
                if part.dnp {
                    return None;
                }
                let far = self.far_side(part.idx, at);
                let pin_is =
                    |names: &[&str]| names.contains(&pin.name.to_ascii_lowercase().as_str());
                if pfet(part)
                    && pin_is(&["d", "s", "drain", "source"])
                    && far.is_some_and(|f| self.supplying(f))
                {
                    Some(format!(
                        "{} ({}, a P-channel MOSFET)",
                        part.refdes,
                        name(part)
                    ))
                } else if blocking_diode(part)
                    && pin_is(&["anode", "a"])
                    && far.is_some_and(|f| self.supplying(f))
                {
                    Some(format!("{} ({}, a series diode)", part.refdes, name(part)))
                } else if ideal_diode(part) && part.kind != "diode" && part.kind != "transistor" {
                    Some(format!(
                        "{} ({}, an ideal-diode or polarity controller)",
                        part.refdes,
                        name(part)
                    ))
                } else if let Some(fuse) = fuse.map(|f| &self.parts[f])
                    && fuse.kind == "fuse"
                    && tvs(part)
                    && pin_is(&["cathode", "k"])
                    && !part
                        .description
                        .to_ascii_lowercase()
                        .contains("bidirectional")
                    && self.supplying(at)
                {
                    Some(format!(
                        "{} with {} ({}) behind it, which blows the fuse on a reversed supply",
                        fuse.refdes,
                        part.refdes,
                        name(part)
                    ))
                } else {
                    None
                }
            })
        })
    }

    /// The other side of a two-terminal path through the part.
    fn far_side(&self, part: usize, net: usize) -> Option<usize> {
        let mut others: Vec<usize> = Vec::new();
        for (_, other) in self.pin_nets(part) {
            if other.index != net && !other.ground && !others.contains(&other.index) {
                others.push(other.index);
            }
        }
        match others.as_slice() {
            [one] => Some(*one),
            _ if self.parts[part].kind == "transistor" => self.transistor_far(part, net),
            _ => None,
        }
    }

    fn transistor_far(&self, part: usize, net: usize) -> Option<usize> {
        let pins = self.pin_nets(part);
        let is =
            |pin: &PinInfo, names: &[&str]| names.contains(&pin.name.to_ascii_lowercase().as_str());
        let d = pins.iter().find(|(p, _)| is(p, &["d", "drain"]))?.0.index;
        let s = pins.iter().find(|(p, _)| is(p, &["s", "source"]))?.0.index;
        pins.iter()
            .find(|(pin, other)| (pin.index == d || pin.index == s) && other.index != net)
            .map(|(_, other)| other.index)
    }

    fn decoupling(&self) -> Vec<Check> {
        let title = "Decoupling";
        let mut out = Vec::new();
        for part in self.sorted_parts() {
            if NOT_IC.contains(&part.kind.as_str()) || part.dnp {
                continue;
            }
            let supplies = self.power_pins(part.idx);
            if supplies.is_empty() {
                continue;
            }
            if self.has_ground() {
                out.push(self.decouple(part, &supplies));
            } else {
                let mut check = Self::check(Category::Power, title, part, State::Unknown);
                check.detail = "The design has no ground net (one named GND, AGND, DGND, PGND, SGND, VSS or 0V, a ground domain, or a net at 0 V), so decoupling to ground cannot be checked.".to_string();
                check.missing =
                    vec!["name the ground net GND, or declare a ground domain".to_string()];
                out.push(check);
            }
        }
        out
    }

    /// A part's power inputs, and the outputs its registry entry asks
    /// decoupling for.
    fn power_pins(&self, part: usize) -> Vec<(&PinInfo, usize)> {
        let asked: Vec<String> = self.parts[part]
            .decoupling
            .iter()
            .map(|d| d.net.to_ascii_lowercase())
            .collect();
        self.pin_nets(part)
            .into_iter()
            .filter(|(pin, net)| {
                let lower = pin.name.to_ascii_lowercase();
                (pin.etype == ElectricalType::PowerInput
                    || (pin.etype == ElectricalType::PowerOutput && asked.contains(&lower)))
                    && !net.ground
                    && ![
                        "gnd", "vss", "agnd", "pgnd", "dgnd", "ground", "ep", "gnd_ep", "epad",
                    ]
                    .iter()
                    .any(|g| lower.starts_with(g))
            })
            .map(|(pin, net)| (pin, net.index))
            .collect()
    }

    fn caps_to_ground(&self, net: usize) -> Vec<(String, Option<f64>)> {
        self.members(net)
            .into_iter()
            .filter(|(part, _)| part.kind == "capacitor" && !part.dnp)
            .filter(|(part, _)| matches!(self.other_net(part.idx, net), Other::One(o) if self.ground(o)))
            .map(|(part, _)| {
                (
                    part.refdes.clone(),
                    part.value.as_deref().and_then(values::capacitance),
                )
            })
            .collect()
    }

    #[allow(clippy::too_many_lines)] // every registry entry of every power pin
    fn decouple(&self, part: &PartInfo<'_>, supplies: &[(&PinInfo, usize)]) -> Check {
        enum Meets {
            Ok,
            Short,
            NoPlacement(f64),
        }
        let title = "Decoupling";
        let mut open = Vec::new();
        let mut far = Vec::new();
        let mut found = Vec::new();
        let mut required = Vec::new();
        let mut distance_asked = false;
        for &(pin, net) in supplies {
            let caps = self.caps_to_ground(net);
            let wanted: Vec<&RequiredDecoupling> = part
                .decoupling
                .iter()
                .filter(|d| d.net.eq_ignore_ascii_case(&pin.name))
                .collect();
            for w in &wanted {
                required.push(format!("{}: {} x {}", pin.name, w.count.max(1), w.value));
                distance_asked |= w.max_distance_mm.is_some();
            }
            // Every entry the registry gives for the pin must be met; the
            // worst one decides.
            let judge = |w: &RequiredDecoupling| -> Meets {
                let count = w.count.max(1) as usize;
                let least = values::capacitance(&w.value);
                let big: Vec<_> = caps
                    .iter()
                    .filter(|(_, f)| least.is_none_or(|l| f.is_some_and(|f| f >= l * 0.999)))
                    .collect();
                if big.len() < count {
                    Meets::Short
                } else if let Some(distance) = w.max_distance_mm {
                    if self.placement.contains_key(&part.refdes) {
                        let near = big
                            .iter()
                            .filter(|(r, _)| self.near(&part.refdes, r, distance))
                            .count();
                        if near >= count {
                            Meets::Ok
                        } else {
                            Meets::Short
                        }
                    } else {
                        Meets::NoPlacement(distance)
                    }
                } else {
                    Meets::Ok
                }
            };
            let meets = if caps.is_empty() {
                Meets::Short
            } else {
                wanted
                    .iter()
                    .map(|w| judge(w))
                    .fold(Meets::Ok, |worst, m| match (&worst, &m) {
                        (Meets::Short, _) | (Meets::NoPlacement(_), Meets::Ok) => worst,
                        _ => m,
                    })
            };
            let net_name = &self.nets[net].name;
            match meets {
                Meets::Short => open.push(format!("{} ({net_name})", pin.name)),
                Meets::NoPlacement(distance) => far.push(format!(
                    "{} ({net_name}, within {} mm)",
                    pin.name,
                    fmt(distance)
                )),
                Meets::Ok => {}
            }
            if !caps.is_empty() {
                let mut refs: Vec<String> = caps.iter().map(|(r, _)| r.clone()).collect();
                refs.dedup();
                let line = format!("{}: {}", pin.name, refs.join(", "));
                if !found.contains(&line) {
                    found.push(line);
                }
            }
        }
        let state = if !open.is_empty() {
            State::Fail
        } else if !far.is_empty() {
            State::Unknown
        } else {
            State::Pass
        };
        let mut check = Self::check(Category::Power, title, part, state);
        let n = count(open.len());
        check.value = Some(n);
        check.limit = Some(0.0);
        check.margin = Some(0.0 - n);
        check.unit = Some("power pins without enough decoupling".to_string());
        let found_text = if found.is_empty() {
            String::new()
        } else {
            format!(" Found: {}.", found.join("; "))
        };
        check.detail = match state {
            State::Fail => format!(
                "{} on {} {} too few capacitors to ground.{found_text}",
                listed(&open, ", "),
                part.refdes,
                if open.len() == 1 { "has" } else { "have" }
            ),
            State::Unknown => {
                check.missing = vec![format!(
                    "place the board (pass --board) to check the distance of {}",
                    listed(&far, "; ")
                )];
                format!(
                    "The required distance of {} cannot be checked: the board has not been placed.{found_text}",
                    listed(&far, "; ")
                )
            }
            State::Pass => format!(
                "Every power pin of {} has a capacitor to ground.{found_text}",
                part.refdes
            ),
        };
        if !required.is_empty() {
            check.source.datasheet =
                Some(datasheet(part, "required_decoupling", &required.join("; ")));
        }
        check.assumptions = vec![
            "Netlist only: a capacitor anywhere on the pin's net counts, and one capacitor serves every pin on that net.".to_string(),
            if distance_asked {
                "Distances are between part centres on the placed board.".to_string()
            } else {
                "No distance is required by the registry, so placement is not checked.".to_string()
            },
        ];
        check
    }

    fn near(&self, a: &str, b: &str, distance: f64) -> bool {
        match (self.placement.get(a), self.placement.get(b)) {
            (Some((ax, ay)), Some((bx, by))) => {
                ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt() <= distance
            }
            _ => false,
        }
    }
}

// --- What the parts are -----------------------------------------------------

fn about(part: &PartInfo<'_>) -> String {
    format!(
        "{} {}",
        part.description,
        part.part_id.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase()
}

/// The words of a text, split on anything that is not a letter or digit.
fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

fn linear(part: &PartInfo<'_>) -> bool {
    let about = about(part);
    words(&about).iter().any(|w| *w == "ldo" || *w == "linear")
}

fn load_switch(part: &PartInfo<'_>) -> bool {
    about(part).contains("load switch")
}

fn switching(part: &PartInfo<'_>) -> bool {
    let about = about(part);
    ["step-down", "step-up", "switching", "converter"]
        .iter()
        .any(|w| about.contains(w))
        || words(&about)
            .iter()
            .any(|w| w.starts_with("buck") || w.starts_with("boost"))
}

fn diode(part: &PartInfo<'_>) -> bool {
    part.kind == "diode" || part.kind == "led"
}

fn tvs(part: &PartInfo<'_>) -> bool {
    let about = about(part);
    diode(part) && (about.contains("tvs") || about.contains("esd") || about.contains("surge"))
}

fn pfet(part: &PartInfo<'_>) -> bool {
    let about = about(part);
    (part.kind == "transistor" || part.kind == "mosfet")
        && (about.contains("p-channel")
            || about.contains("p_mosfet")
            || words(&about).contains(&"pmos"))
}

fn ideal_diode(part: &PartInfo<'_>) -> bool {
    let about = about(part);
    [
        "ideal-diode",
        "ideal diode",
        "reverse-polarity",
        "reverse polarity",
    ]
    .iter()
    .any(|w| about.contains(w))
}

fn blocking_diode(part: &PartInfo<'_>) -> bool {
    let about = about(part);
    part.kind == "diode"
        && !tvs(part)
        && !(about.contains("zener") || words(&about).contains(&"led") || about.contains("led_"))
}

fn series(part: &PartInfo<'_>) -> bool {
    part.kind == "fuse"
        || (matches!(part.kind.as_str(), "inductor" | "ferrite" | "filter") && part.pins.len() == 2)
        || (zero_ohm(part) && part.pins.len() == 2)
}

/// A resistor whose value is 0 ohm (`0R`, `0`): a link between two nets.
fn zero_ohm(part: &PartInfo<'_>) -> bool {
    part.kind == "resistor"
        && part
            .value
            .as_deref()
            .and_then(values::resistance)
            .is_some_and(|ohms| ohms <= 0.0)
}

fn ceramic(part: &PartInfo<'_>) -> bool {
    let words = format!(
        "{} {}",
        about(part),
        part.properties
            .get("dielectric")
            .map_or(String::new(), |d| d.to_ascii_lowercase())
    );
    part.kind == "capacitor"
        && !["electrolytic", "tantalum", "polymer", "supercap"]
            .iter()
            .any(|w| words.contains(w))
        && [
            "mlcc", "ceramic", "x5r", "x7r", "x6s", "x7s", "x8r", "y5v", "z5u", "c0g", "np0",
        ]
        .iter()
        .any(|w| words.contains(w))
}

/// A count of nets or pins as a check value: far below 2^52, so exact.
#[allow(clippy::cast_precision_loss)]
fn count(n: usize) -> f64 {
    n as f64
}

/// Class I (C0G, NP0) when the source or the part says so; else class II.
fn class_i(part: &PartInfo<'_>) -> bool {
    if let Some(d) = part.properties.get("dielectric").filter(|d| !d.is_empty()) {
        let d = d.to_ascii_uppercase();
        ["C0G", "NP0", "COG", "NPO"].iter().any(|w| d.contains(w))
    } else {
        let d = part.description.to_ascii_uppercase();
        (d.contains("C0G") || d.contains("NP0")) && !(d.contains("X5R") || d.contains("X7R"))
    }
}

/// A generic part is a family of values: its registry ratings are not the
/// chosen part's.
fn generic(part: &PartInfo<'_>) -> bool {
    let d = part.description.to_ascii_lowercase();
    part.mpn.is_none() || d.contains("any value") || d.contains("generic")
}

fn name(part: &PartInfo<'_>) -> String {
    part.mpn
        .clone()
        .or_else(|| part.part_id.clone())
        .unwrap_or_else(|| part.kind.clone())
}

fn power_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["vdd", "vcc", "vin", "vbat", "vbus", "pvin", "v+"]
        .iter()
        .any(|p| n.starts_with(p))
        || ["avdd", "dvdd", "pvdd", "avcc", "dvcc", "pvcc"]
            .iter()
            .any(|p| n.starts_with(p))
}

fn power_in(pin: &PinInfo) -> bool {
    pin.etype == ElectricalType::PowerInput || power_name(&pin.name)
}

/// The registry's max_current_ma is what a part draws, unless the part
/// supplies a rail, where it is what the part can give.
fn supply_current(part: &PartInfo<'_>) -> Option<f64> {
    let amps = part.oc.and_then(|oc| oc.max_current_ma)?;
    (!supplies_rail(part)).then_some(amps / 1000.0)
}

fn supplies_rail(part: &PartInfo<'_>) -> bool {
    let budget = part.oc.and_then(|oc| oc.power_budget);
    budget == Some(true)
        || (budget != Some(false)
            && part
                .pins
                .iter()
                .any(|p| p.etype == ElectricalType::PowerOutput))
}

fn ic_draw(part: &PartInfo<'_>, pin: &PinInfo) -> Known {
    if !power_in(pin) {
        return Ok(0.0);
    }
    supply_current(part).ok_or_else(|| vec![no_supply_current(part)])
}

/// Why a part's supply current is not known: the registry has no
/// max_current_ma, or it has one that reads as what the part supplies.
fn no_supply_current(part: &PartInfo<'_>) -> String {
    if part.oc.and_then(|oc| oc.max_current_ma).is_some() {
        format!(
            "{} ({}): its max_current_ma is read as the current it supplies, not what it draws, because it has a power_output pin; set power_budget = false in its registry entry if that figure is its draw",
            part.refdes,
            name(part)
        )
    } else {
        format!(
            "{} ({}): its supply current (max_current_ma) is not in the registry",
            part.refdes,
            name(part)
        )
    }
}

fn resistance(part: &PartInfo<'_>) -> Known {
    match part.value.as_deref().and_then(values::resistance) {
        // A link has no resistance a current or a divider can be computed
        // from: the callers that need one treat it as a series part.
        Some(ohms) if ohms <= 0.0 => Err(vec![format!(
            "{}: it is a 0 ohm link, not a resistance a current can be computed from",
            part.refdes
        )]),
        Some(ohms) => Ok(ohms),
        None => Err(vec![format!(
            "{}: its value {} is not a resistance Synth can read",
            part.refdes,
            part.value
                .as_ref()
                .map_or_else(|| "(none)".to_string(), |v| format!("\"{v}\""))
        )]),
    }
}

fn capacitor_rating(part: &PartInfo<'_>) -> Option<(f64, String, Option<Datasheet>)> {
    if let Some(text) = part.properties.get("voltage")
        && let Some(volts) = values::voltage(text)
    {
        return Some((volts, format!("the source (voltage \"{text}\")"), None));
    }
    if let Some(text) = &part.value
        && let Some(volts) = values::voltage(text)
    {
        return Some((volts, format!("the source (value \"{text}\")"), None));
    }
    if !generic(part)
        && let Some(max) = part.oc.and_then(|oc| oc.max_voltage_v)
    {
        return Some((
            max,
            "the registry (max_voltage_v)".to_string(),
            Some(datasheet(part, "max_voltage_v", &format!("{} V", fmt(max)))),
        ));
    }
    None
}

/// The smallest usual ceramic rating at or above `volts`.
fn rating_for(volts: f64) -> f64 {
    [6.3, 10.0, 16.0, 25.0, 35.0, 50.0, 63.0, 100.0, 250.0]
        .into_iter()
        .find(|&r| r >= volts)
        .unwrap_or(250.0)
}

fn datasheet(part: &PartInfo<'_>, field: &str, value: &str) -> Datasheet {
    Datasheet {
        part: name(part),
        field: field.to_string(),
        value: value.to_string(),
        revision: part.datasheet_revision.clone(),
        url: part.datasheet_url.clone(),
        registry: part.part_id.clone(),
    }
}

/// Whether a pin's name says it is a ground pin: GND, VSS and their
/// numbered or analog forms (`gnd_2`, `vssa`, `agnd`).
fn ground_pin_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ground_name(&lower) || lower == "vssa" || lower.starts_with("gnd")
}

/// Whether a net name is a ground's: GND, AGND, DGND, PGND, SGND, VSS or 0V,
/// with an optional `_suffix`.
pub fn ground_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let head = lower.split('_').next().unwrap_or("");
    matches!(
        head,
        "gnd" | "agnd" | "dgnd" | "pgnd" | "sgnd" | "vss" | "0v"
    )
}

// --- Small things ---------------------------------------------------------

fn total(results: Vec<Known>) -> Known {
    let mut why = Vec::new();
    let mut sum = 0.0;
    for result in results {
        match result {
            Ok(amps) => sum += amps,
            Err(w) => why.extend(w),
        }
    }
    if why.is_empty() {
        Ok(sum)
    } else {
        dedup(&mut why);
        Err(why)
    }
}

/// Remove repeats, keeping the first of each.
pub(crate) fn dedup(items: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    items.retain(|item| seen.insert(item.clone()));
}

/// Set value, limit, margin and state for an upper limit.
pub(crate) fn set_upper(check: &mut Check, value: f64, limit: f64, unit: &str) {
    check.value = Some(round6(value));
    check.limit = Some(round6(limit));
    check.margin = Some(round6(limit - value));
    check.unit = Some(unit.to_string());
    check.state = if value <= limit + 1e-12 {
        State::Pass
    } else {
        State::Fail
    };
}

pub(crate) fn inputs(pairs: &[(&str, serde_json::Value)]) -> BTreeMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

pub(crate) fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn pct(factor: f64) -> String {
    format!("{} %", (factor * 100.0).round())
}

pub(crate) fn round6(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

/// A number with at most three decimals and no trailing zeros.
pub(crate) fn fmt(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        let text = format!("{rounded:.3}");
        text.trim_end_matches('0').to_string()
    }
}

fn fmt_ohms(ohms: f64) -> String {
    if ohms >= 1e6 {
        format!("{} Mohm", fmt(ohms / 1e6))
    } else if ohms >= 1e3 {
        format!("{} kohm", fmt(ohms / 1e3))
    } else {
        format!("{} ohm", fmt(ohms))
    }
}

/// At most three items, and how many more.
pub(crate) fn listed(items: &[String], by: &str) -> String {
    let mut items = items.to_vec();
    dedup(&mut items);
    if items.len() <= 3 {
        items.join(by)
    } else {
        format!("{}{by}and {} more", items[..3].join(by), items.len() - 3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grounds_are_known_by_name() {
        for name in [
            "GND", "agnd", "DGND", "PGND", "SGND", "VSS", "0V", "GND_ISO",
        ] {
            assert!(ground_name(name), "{name}");
        }
        for name in ["+3V3", "GNDX", "VSSA", "RET"] {
            assert!(!ground_name(name), "{name}");
        }
    }

    #[test]
    fn numbers_print_without_trailing_zeros() {
        assert_eq!(fmt(1.0), "1");
        assert_eq!(fmt(1.7), "1.7");
        assert_eq!(fmt(0.123_456), "0.123");
        assert_eq!(slug("Regulator load current"), "regulator-load-current");
        assert_eq!(rating_for(6.6), 10.0);
    }
}
