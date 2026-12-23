// SPDX-License-Identifier: Apache-2.0

//! Sections for a schematic whose source declares none.
//!
//! A board with no `group` blocks would otherwise export as one undivided
//! page. A reader finds a circuit faster when each functional block sits in
//! its own labelled, outlined section: the connector with its protection, the
//! charger, the regulator, the microcontroller with its support parts.
//!
//! [`with_inferred_sections`] gives such a board those sections. A board that
//! declares any `group` or `sheet`, has fewer than ten parts, or gives no
//! useful split, is left as it is. The sections are an annotation, like declared groups: they never
//! change connectivity.

use std::collections::{BTreeMap, BTreeSet};

use synth_ir::{Board, Component, ComponentId, Group, NetId, PinId, infer_power_domains};
use synth_registry::ElectricalType;

/// A net with more endpoints than this ties no part to another: a bus or a
/// rail, not a private connection.
const PRIVATE_NET_MAX_ENDPOINTS: usize = 6;

/// A capacitor at or above this value (in farads) belongs with the part that
/// supplies its rail; a smaller one is a bypass for the part it sits beside.
const BULK_FARADS: f64 = 4.0e-6;

/// A board with fewer parts than this reads at a glance, so a section outline
/// would only add noise.
const MIN_PARTS: usize = 10;

/// The most sections a page gets. More outlines read as clutter, and the
/// smallest are folded into [`OTHER`].
const MAX_SECTIONS: usize = 5;

/// The name of the section that takes the parts no block claims.
const OTHER: &str = "Other";

/// How a part acts in the circuit, which decides the section it anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Connector,
    Charger,
    Regulator,
    Controller,
    Sensor,
    Memory,
    Other,
}

impl Role {
    fn of(kind: &str) -> Option<Self> {
        match kind {
            "connector" => Some(Self::Connector),
            "charger" => Some(Self::Charger),
            "regulator" => Some(Self::Regulator),
            "mcu" | "fpga" | "modem" => Some(Self::Controller),
            "sensor" | "opamp" => Some(Self::Sensor),
            "memory" => Some(Self::Memory),
            "ic" | "secure_element" | "level_shifter" | "display" | "relay" | "filter" => {
                Some(Self::Other)
            }
            _ => None,
        }
    }

    fn title(self, refdes: &str) -> String {
        let word = match self {
            Self::Connector => "Connector",
            Self::Charger => "Charger",
            Self::Regulator => "Regulator",
            Self::Controller => "Controller",
            Self::Sensor => "Sensor",
            Self::Memory => "Memory",
            Self::Other => "Circuit",
        };
        format!("{word} {refdes}")
    }
}

/// `board` with its parts split into sections, or `None` when it already has
/// any (`group` or `sheet`) or the split would not help.
#[must_use]
pub fn with_inferred_sections(board: &Board) -> Option<Board> {
    if board.components.len() < MIN_PARTS
        || !board.groups.is_empty()
        || board
            .components
            .iter()
            .any(|c| c.group.is_some() || c.sheet.is_some())
    {
        return None;
    }
    let assigned = assign(board)?;
    let mut out = board.clone();
    // `assign` found an anchor, so there is a first part.
    let span = board.components.first()?.source_span;
    let mut titles: Vec<&String> = assigned
        .values()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // Keep the order the sections were found in, not the alphabet.
    titles.sort_by_key(|title| {
        board
            .components
            .iter()
            .position(|c| assigned.get(&c.id) == Some(*title))
            .unwrap_or(usize::MAX)
    });
    out.groups = titles
        .iter()
        .map(|title| Group {
            name: (*title).clone(),
            title: None,
            color: None,
            region: None,
            source_span: span,
        })
        .collect();
    for component in &mut out.components {
        component.group = assigned.get(&component.id).cloned();
    }
    Some(out)
}

/// The section of every part, or `None` when there is nothing worth splitting.
fn assign(board: &Board) -> Option<BTreeMap<ComponentId, String>> {
    let domains = infer_power_domains(board);
    // A net no inference called a rail still carries a supply when many pins
    // share it. Ground, however shared, ties no part to another.
    let is_ground = |net: &synth_ir::Net| {
        domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_ground)
            || net.endpoints.iter().any(|e| {
                board.pin(e.component, e.pin).is_some_and(|pin| {
                    let name = pin.name.to_ascii_lowercase();
                    pin.electrical_type == ElectricalType::GroundReference
                        || name.contains("gnd")
                        || name.starts_with("vss")
                })
            })
    };
    let ground: BTreeSet<NetId> = board
        .nets
        .iter()
        .filter(|net| is_ground(net))
        .map(|net| net.id)
        .collect();
    let is_supply = |net: &synth_ir::Net| {
        domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_rail)
            || net.endpoints.len() > PRIVATE_NET_MAX_ENDPOINTS
    };

    // Each anchor part opens a section, in the order the source declares them
    // but with sources and connectors first, so the page reads input to output.
    let mut anchors: Vec<(&Component, Role)> = board
        .components
        .iter()
        .filter(|c| !c.dnp || c.part.is_some())
        .filter_map(|c| Role::of(&c.kind).map(|role| (c, role)))
        .collect();
    anchors.sort_by_key(|(_, role)| *role);
    if anchors.is_empty() {
        return None;
    }

    // Nets of each part, split into private signals and supplies.
    let mut signals: BTreeMap<ComponentId, BTreeSet<NetId>> = BTreeMap::new();
    let mut supplies: BTreeMap<ComponentId, BTreeSet<NetId>> = BTreeMap::new();
    let mut sources: BTreeSet<(ComponentId, NetId)> = BTreeSet::new();
    for net in &board.nets {
        if ground.contains(&net.id) {
            continue;
        }
        for endpoint in &net.endpoints {
            if is_supply(net) {
                supplies
                    .entry(endpoint.component)
                    .or_default()
                    .insert(net.id);
                if drives(board, endpoint.component, endpoint.pin) {
                    sources.insert((endpoint.component, net.id));
                }
            } else if net.endpoints.len() <= PRIVATE_NET_MAX_ENDPOINTS {
                signals
                    .entry(endpoint.component)
                    .or_default()
                    .insert(net.id);
            }
        }
    }

    let mut section: BTreeMap<ComponentId, String> = BTreeMap::new();
    for (component, role) in &anchors {
        section.insert(component.id, role.title(&component.refdes));
    }

    // A part is claimed by the section it shares most private nets with;
    // parts that only touch other parts' sections follow on in later rounds.
    let mut pending: Vec<&Component> = board
        .components
        .iter()
        .filter(|c| !section.contains_key(&c.id))
        .collect();
    let empty = BTreeSet::new();
    loop {
        let mut claimed = Vec::new();
        for component in &pending {
            let own = signals.get(&component.id).unwrap_or(&empty);
            let mut votes: BTreeMap<&String, usize> = BTreeMap::new();
            for (other, title) in &section {
                let shared = signals
                    .get(other)
                    .unwrap_or(&empty)
                    .intersection(own)
                    .count();
                if shared > 0 {
                    *votes.entry(title).or_default() += shared;
                }
            }
            if let Some(title) = best(&votes, &section, &anchors, component.kind == "diode") {
                claimed.push((component.id, title));
            }
        }
        if claimed.is_empty() {
            break;
        }
        for (id, title) in claimed {
            section.insert(id, title);
        }
        pending.retain(|c| !section.contains_key(&c.id));
    }

    // What touches only supplies: a bulk capacitor goes with the part that
    // sources its rail, a bypass or a pull with a part that draws from it.
    for component in pending {
        let rails = supplies.get(&component.id).unwrap_or(&empty);
        let bulk =
            component.kind == "capacitor" && farads(component).is_some_and(|f| f >= BULK_FARADS);
        let mut votes: BTreeMap<&String, usize> = BTreeMap::new();
        for (anchor, role) in &anchors {
            let theirs = supplies.get(&anchor.id).unwrap_or(&empty);
            let shared = theirs.intersection(rails).count();
            if shared == 0 {
                continue;
            }
            let supplies_rail = rails.iter().any(|net| sources.contains(&(anchor.id, *net)));
            // A bypass goes to a chip that draws from the rail, never a header.
            if supplies_rail == bulk && (bulk || *role != Role::Connector) {
                *votes.entry(&section[&anchor.id]).or_default() += shared;
            }
        }
        if votes.is_empty() {
            // No part of the wanted kind: any part on the rail will do.
            for (anchor, _) in &anchors {
                let shared = supplies
                    .get(&anchor.id)
                    .unwrap_or(&empty)
                    .intersection(rails)
                    .count();
                if shared > 0 {
                    *votes.entry(&section[&anchor.id]).or_default() += shared;
                }
            }
        }
        let title = best(&votes, &section, &anchors, false).unwrap_or_else(|| OTHER.to_string());
        section.insert(component.id, title);
    }

    // Fold the smallest sections into `Other` until the page is not crowded.
    loop {
        let mut count: BTreeMap<String, usize> = BTreeMap::new();
        for title in section.values() {
            *count.entry(title.clone()).or_default() += 1;
        }
        if count.len() <= MAX_SECTIONS {
            break;
        }
        // Fewest parts first; the later section goes on a tie.
        let Some(smallest) = count
            .iter()
            .filter(|(title, _)| title.as_str() != OTHER)
            .min_by_key(|(title, n)| (**n, std::cmp::Reverse((*title).clone())))
            .map(|(title, _)| title.clone())
        else {
            break;
        };
        for title in section.values_mut() {
            if *title == smallest {
                *title = OTHER.to_string();
            }
        }
    }
    let titles: BTreeSet<&String> = section.values().collect();
    // One section is no split at all, and a page of leftovers says nothing.
    if titles.len() < 2 || titles.iter().all(|t| t.as_str() == OTHER) {
        return None;
    }
    Some(section)
}

/// The best-voted section; the earliest anchor wins a tie.
fn best(
    votes: &BTreeMap<&String, usize>,
    section: &BTreeMap<ComponentId, String>,
    anchors: &[(&Component, Role)],
    guards_a_connector: bool,
) -> Option<String> {
    let top = *votes.values().max()?;
    // A tie goes to a chip over a connector: a bypass capacitor or a pull-up
    // belongs with the part it serves, not the header that shares its net. A
    // protection diode is the exception: it sits with the connector it guards.
    let order = |title: &String| {
        let at = anchors
            .iter()
            .position(|(c, _)| section.get(&c.id) == Some(title));
        (
            at.is_none_or(|i| (anchors[i].1 == Role::Connector) != guards_a_connector),
            at.unwrap_or(usize::MAX),
        )
    };
    votes
        .iter()
        .filter(|(_, n)| **n == top)
        .map(|(title, _)| (*title).clone())
        .min_by_key(order)
}

/// Whether the pin sources a supply.
fn drives(board: &Board, component: ComponentId, pin: PinId) -> bool {
    board
        .pin(component, pin)
        .is_some_and(|p| p.electrical_type == ElectricalType::PowerOutput)
}

/// A capacitor's value in farads, from text such as `4.7uF` or `100nF`.
fn farads(component: &Component) -> Option<f64> {
    let text = component.value.as_deref()?.trim().to_ascii_lowercase();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let number: f64 = text[..split].parse().ok()?;
    let unit = text[split..].trim_start();
    let scale = if unit.starts_with("pf") || unit.starts_with('p') {
        1e-12
    } else if unit.starts_with("nf") || unit.starts_with('n') {
        1e-9
    } else if unit.starts_with("uf") || unit.starts_with('u') || unit.starts_with('µ') {
        1e-6
    } else if unit.starts_with("mf") || unit.starts_with('m') {
        1e-3
    } else if unit.starts_with('f') {
        1.0
    } else {
        return None;
    };
    Some(number * scale)
}
