// SPDX-License-Identifier: Apache-2.0

//! Placement roles from the fab guides: which parts radiate, which are
//! disturbed by heat or mechanical stress, and what evidence says so.
//!
//! The classifiers answer one question each and never move a part. A role is
//! either read from the part's pin map (`by pin`) or from its kind and id
//! (`by kind`); an unresolved part carries no role and is recorded as an
//! assumption instead of being guessed.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use synth_geometry::{Point, nm_to_mm};
use synth_ir::{Board, Component, ComponentId, recognize_clusters};
use synth_registry::PinCapability;

use crate::Placement;

/// A placed part's role in the guides' keep-apart rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartRole {
    /// Radiates: a switching node or a clock output.
    Noisy,
    /// Disturbed by nearby switching: an analog, RF or feedback pin.
    Sensitive,
    /// Dissipates enough power to warm its neighbourhood.
    Hot,
    /// Its reading drifts with temperature.
    TempSensitive,
    /// Its reading drifts with board flex, so it stays off mounting holes.
    StressSensitive,
}

/// Where a role came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleEvidence {
    /// A pin capability on the part.
    ByPin,
    /// The part's kind, id or declared thermal data.
    ByKind,
}

/// One role and the evidence that assigned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleAssignment {
    pub role: PartRole,
    pub evidence: RoleEvidence,
}

/// Every placed part's roles, in board declaration order.
#[derive(Debug, Clone, PartialEq)]
pub struct RoleClassification {
    /// Components with at least one role, in board order.
    parts: Vec<(ComponentId, Vec<RoleAssignment>)>,
    /// What could not be classified, and why.
    pub assumptions: Vec<String>,
}

impl RoleClassification {
    /// The roles assigned to `id`; empty for an unclassified part.
    #[must_use]
    pub fn roles(&self, id: ComponentId) -> &[RoleAssignment] {
        self.parts
            .iter()
            .find(|(component, _)| *component == id)
            .map_or(&[], |(_, roles)| roles.as_slice())
    }

    /// Whether `id` carries `role`.
    #[must_use]
    pub fn has(&self, id: ComponentId, role: PartRole) -> bool {
        self.roles(id).iter().any(|assigned| assigned.role == role)
    }

    /// The evidence for `role` on `id`, when it has the role.
    #[must_use]
    pub fn evidence(&self, id: ComponentId, role: PartRole) -> Option<RoleEvidence> {
        self.roles(id)
            .iter()
            .find(|assigned| assigned.role == role)
            .map(|assigned| assigned.evidence)
    }
}

/// Junction-temperature rise above ambient at which a part counts as hot.
const HOT_RISE_C: f64 = 20.0;

/// Classify every component on `board`.
#[must_use]
pub fn classify(board: &Board) -> RoleClassification {
    let mut parts = Vec::new();
    let mut assumptions = Vec::new();
    for component in &board.components {
        if component.part.is_none() {
            assumptions.push(format!(
                "{} has no resolved registry part; no placement role was assigned",
                component.refdes
            ));
            continue;
        }
        let roles = roles_of(component);
        if !roles.is_empty() {
            parts.push((component.id, roles));
        }
    }
    RoleClassification { parts, assumptions }
}

/// Roles of one component, in a fixed order: Noisy, Sensitive, Hot,
/// TempSensitive, StressSensitive.
#[must_use]
pub fn roles_of(component: &Component) -> Vec<RoleAssignment> {
    let mut roles = Vec::new();
    let mut assign = |role, evidence| {
        if !roles
            .iter()
            .any(|assigned: &RoleAssignment| assigned.role == role)
        {
            roles.push(RoleAssignment { role, evidence });
        }
    };

    if let Some(part) = component.part.as_ref() {
        let mut noisy_pin = false;
        let mut sensitive_pin = false;
        for pin in &part.pins {
            noisy_pin |= pin.capabilities.iter().any(|capability| {
                matches!(
                    capability,
                    PinCapability::SwitchNode | PinCapability::ClockOutput
                )
            });
            sensitive_pin |= pin.capabilities.iter().any(|capability| {
                matches!(
                    capability,
                    PinCapability::AnalogInput | PinCapability::RfFeed | PinCapability::Feedback
                )
            });
        }
        if noisy_pin {
            assign(PartRole::Noisy, RoleEvidence::ByPin);
        }
        if sensitive_pin {
            assign(PartRole::Sensitive, RoleEvidence::ByPin);
        }
        if let Some(operating) = part.operating_conditions.as_ref()
            && let (Some(power_mw), Some(theta_c_per_w)) =
                (operating.max_power_mw, operating.thermal_resistance_c_per_w)
            && power_mw * theta_c_per_w / 1000.0 >= HOT_RISE_C
        {
            assign(PartRole::Hot, RoleEvidence::ByKind);
        }
    }

    if is_crystal(component) {
        assign(PartRole::Sensitive, RoleEvidence::ByKind);
        assign(PartRole::StressSensitive, RoleEvidence::ByKind);
    }
    if has_kind(component, &["sensor"]) {
        assign(PartRole::TempSensitive, RoleEvidence::ByKind);
        assign(PartRole::StressSensitive, RoleEvidence::ByKind);
    }
    if has_kind(component, &["opamp"]) {
        assign(PartRole::Sensitive, RoleEvidence::ByKind);
    }
    if has_kind(component, &["antenna"]) {
        assign(PartRole::Sensitive, RoleEvidence::ByKind);
    }
    if is_switching_converter(component) || has_kind(component, &["buck", "boost"]) {
        assign(PartRole::Noisy, RoleEvidence::ByKind);
    }
    roles
}

/// Whether the source kind or the resolved registry kind is one of `kinds`.
/// The source kind is user-written; the registry kind is the datasheet's.
fn has_kind(component: &Component, kinds: &[&str]) -> bool {
    kinds.contains(&component.kind.as_str())
        || component
            .part
            .as_ref()
            .is_some_and(|part| kinds.contains(&part.kind.as_str()))
}

/// Whether a component is a crystal or oscillator.
#[must_use]
pub fn is_crystal(component: &Component) -> bool {
    let id = component
        .part
        .as_ref()
        .map_or_default(|part| part.id.0.to_ascii_lowercase());
    has_kind(component, &["crystal", "oscillator"])
        || id.contains("xtal")
        || id.contains("crystal")
        || id.contains("osc")
}

/// Whether a component is a switching converter (buck/boost/DC-DC).
#[must_use]
pub fn is_switching_converter(component: &Component) -> bool {
    let id = component
        .part
        .as_ref()
        .map_or_default(|part| part.id.0.to_ascii_lowercase());
    id.contains("buck") || id.contains("boost") || id.contains("dcdc") || id.contains("dc_dc")
}

/// The closest pair the guides keep apart, in millimetres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Separation {
    /// The role-bearing part of the pair.
    pub component: ComponentId,
    /// The role that made it a candidate.
    pub role: PartRole,
    pub evidence: RoleEvidence,
    /// The other part, and its role when it has one (a mounting hole has none).
    pub other: ComponentId,
    pub other_role: Option<PartRole>,
    pub other_evidence: Option<RoleEvidence>,
    pub distance_mm: f64,
}

/// Closest `Noisy` part to a `Sensitive` part in another group or cluster.
#[must_use]
pub fn closest_noise_pair(
    board: &Board,
    placement: &Placement,
    roles: &RoleClassification,
) -> Option<Separation> {
    closest_apart_pair(
        board,
        placement,
        roles,
        PartRole::Noisy,
        Some(PartRole::Sensitive),
    )
}

/// Closest `Hot` part to a `TempSensitive` part in another group or cluster.
#[must_use]
pub fn closest_thermal_pair(
    board: &Board,
    placement: &Placement,
    roles: &RoleClassification,
) -> Option<Separation> {
    closest_apart_pair(
        board,
        placement,
        roles,
        PartRole::Hot,
        Some(PartRole::TempSensitive),
    )
}

/// Closest `StressSensitive` part to a mounting hole.
#[must_use]
pub fn closest_stress_pair(
    board: &Board,
    placement: &Placement,
    roles: &RoleClassification,
) -> Option<Separation> {
    closest_apart_pair(board, placement, roles, PartRole::StressSensitive, None)
}

/// The closest pair with `first` on one side and `second` (or a mounting
/// hole, when `second` is `None`) on the other, across group and cluster
/// boundaries.
fn closest_apart_pair(
    board: &Board,
    placement: &Placement,
    roles: &RoleClassification,
    first: PartRole,
    second: Option<PartRole>,
) -> Option<Separation> {
    let (territory, cluster_of) = territories(board);
    let centre = |id: ComponentId| {
        placement
            .components
            .iter()
            .find(|placed| placed.id == id)
            .map(|placed| placed.center)
    };
    let is_second = |component: &Component| match second {
        Some(role) => roles.has(component.id, role),
        None => has_kind(component, &["mounting_hole"]),
    };

    let mut best: Option<Separation> = None;
    for (index, a) in board.components.iter().enumerate() {
        for b in &board.components[index + 1..] {
            if !apart(a.id, b.id, &territory, &cluster_of) {
                continue;
            }
            let (head, tail) = if roles.has(a.id, first) && is_second(b) {
                (a, b)
            } else if roles.has(b.id, first) && is_second(a) {
                (b, a)
            } else {
                continue;
            };
            let (Some(head_centre), Some(tail_centre)) = (centre(head.id), centre(tail.id)) else {
                continue;
            };
            let distance_mm = centre_distance_mm(head_centre, tail_centre);
            if best.is_none_or(|pair| distance_mm < pair.distance_mm) {
                let other_role = second.and_then(|role| {
                    roles
                        .evidence(tail.id, role)
                        .map(|evidence| (role, evidence))
                });
                best = Some(Separation {
                    component: head.id,
                    role: first,
                    evidence: roles
                        .evidence(head.id, first)
                        .expect("the head carries the role it was chosen for"),
                    other: tail.id,
                    other_role: other_role.map(|(role, _)| role),
                    other_evidence: other_role.map(|(_, evidence)| evidence),
                    distance_mm,
                });
            }
        }
    }
    best
}

/// Each component's group-or-cluster territory, and the cluster it belongs
/// to. Two parts in one cluster are never measured against each other.
fn territories(board: &Board) -> (HashMap<ComponentId, String>, HashMap<ComponentId, usize>) {
    let clusters = recognize_clusters(board);
    let mut cluster_of = HashMap::new();
    for (index, cluster) in clusters.iter().enumerate() {
        cluster_of.insert(cluster.anchor, index);
        for member in &cluster.members {
            cluster_of.insert(member.component, index);
        }
    }
    let mut territory = HashMap::new();
    for component in &board.components {
        let name = if let Some(group) = component.group.as_deref() {
            format!("group:{group}")
        } else if let Some(index) = cluster_of.get(&component.id) {
            let anchor = clusters[*index].anchor;
            board
                .component(anchor)
                .and_then(|anchor| anchor.group.as_deref())
                .map_or_else(
                    || format!("cluster:{}", anchor.0),
                    |group| format!("group:{group}"),
                )
        } else {
            format!("part:{}", component.id.0)
        };
        territory.insert(component.id, name);
    }
    (territory, cluster_of)
}

/// Whether two parts sit in different territories and no one cluster.
fn apart(
    a: ComponentId,
    b: ComponentId,
    territory: &HashMap<ComponentId, String>,
    cluster_of: &HashMap<ComponentId, usize>,
) -> bool {
    if a == b {
        return false;
    }
    if let (Some(cluster_a), Some(cluster_b)) = (cluster_of.get(&a), cluster_of.get(&b))
        && cluster_a == cluster_b
    {
        return false;
    }
    territory.get(&a) != territory.get(&b)
}

/// Centre-to-centre distance in millimetres.
fn centre_distance_mm(a: Point, b: Point) -> f64 {
    let dx = nm_to_mm(a.x_nm - b.x_nm);
    let dy = nm_to_mm(a.y_nm - b.y_nm);
    (dx * dx + dy * dy).sqrt()
}

/// Warning distance between a noisy part and a sensitive one. Millimetres.
pub const NOISE_SEPARATION_MM: f64 = 5.0;
/// Warning distance between a hot part and a temperature-sensitive one.
pub const THERMAL_SEPARATION_MM: f64 = 5.0;
/// Warning distance between a stress-sensitive part and a mounting hole.
pub const STRESS_CLEARANCE_MM: f64 = 2.0;

/// A guide rule the placement breaks, worded for a reviewer.
#[derive(Debug, Clone, PartialEq)]
pub struct RoleWarning {
    /// `W-SYNTH-DRC-026`, `-027` or `-028`.
    pub code: &'static str,
    pub message: String,
    pub components: Vec<ComponentId>,
    /// Courtyard centre of the role-bearing part.
    pub position: Option<Point>,
}

/// One warning per rule when the closest pair is inside its limit.
#[must_use]
pub fn role_warnings(board: &Board, placement: &Placement) -> Vec<RoleWarning> {
    let roles = classify(board);
    let mut out = Vec::new();
    if let Some(pair) = closest_noise_pair(board, placement, &roles)
        && pair.distance_mm < NOISE_SEPARATION_MM
    {
        out.push(warn(
            board,
            placement,
            "W-SYNTH-DRC-026",
            &pair,
            NOISE_SEPARATION_MM,
        ));
    }
    if let Some(pair) = closest_thermal_pair(board, placement, &roles)
        && pair.distance_mm < THERMAL_SEPARATION_MM
    {
        out.push(warn(
            board,
            placement,
            "W-SYNTH-DRC-027",
            &pair,
            THERMAL_SEPARATION_MM,
        ));
    }
    if let Some(pair) = closest_stress_pair(board, placement, &roles)
        && pair.distance_mm < STRESS_CLEARANCE_MM
    {
        out.push(warn(
            board,
            placement,
            "W-SYNTH-DRC-028",
            &pair,
            STRESS_CLEARANCE_MM,
        ));
    }
    out
}

fn warn(
    board: &Board,
    placement: &Placement,
    code: &'static str,
    pair: &Separation,
    limit_mm: f64,
) -> RoleWarning {
    let refdes = |id: ComponentId| {
        board
            .component(id)
            .map_or_else(|| format!("#{id:?}"), |component| component.refdes.clone())
    };
    let here = refdes(pair.component);
    let there = refdes(pair.other);
    let role = role_name(pair.role);
    let evidence = evidence_name(pair.evidence);
    let other = match (pair.other_role, pair.other_evidence) {
        (Some(role), Some(evidence)) => format!(
            "{there}, {role} by {evidence}",
            role = role_name(role),
            evidence = evidence_name(evidence)
        ),
        _ => format!("{there}, a mounting hole"),
    };
    let message = if pair.other_role.is_some() {
        format!(
            "{here} is {role} by {evidence} and sits {distance:.1} mm from {other}; \
             keep their centres at least {limit_mm:.1} mm apart",
            distance = pair.distance_mm
        )
    } else {
        format!(
            "{here} is {role} by {evidence} and sits {distance:.1} mm from {other}; \
             keep its centre at least {limit_mm:.1} mm from the hole centre",
            distance = pair.distance_mm
        )
    };
    RoleWarning {
        code,
        message,
        components: vec![pair.component, pair.other],
        position: placement
            .components
            .iter()
            .find(|placed| placed.id == pair.component)
            .map(|placed| placed.center),
    }
}

fn role_name(role: PartRole) -> &'static str {
    match role {
        PartRole::Noisy => "noisy",
        PartRole::Sensitive => "sensitive",
        PartRole::Hot => "hot",
        PartRole::TempSensitive => "temperature-sensitive",
        PartRole::StressSensitive => "stress-sensitive",
    }
}

fn evidence_name(evidence: RoleEvidence) -> &'static str {
    match evidence {
        RoleEvidence::ByPin => "pin",
        RoleEvidence::ByKind => "kind",
    }
}
