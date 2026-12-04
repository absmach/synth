// SPDX-License-Identifier: Apache-2.0

//! Placement roles from the fab guides: which parts radiate, which are
//! disturbed by heat or mechanical stress, and what evidence says so.
//!
//! The classifiers answer one question each and never move a part. A role is
//! either read from the part's pin map (`by pin`) or from its kind and id
//! (`by kind`); an unresolved part carries no role and is recorded as an
//! assumption instead of being guessed.

use serde::{Deserialize, Serialize};
use synth_ir::{Board, Component, ComponentId};
use synth_registry::PinCapability;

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
    if component.kind.as_str() == "sensor" {
        assign(PartRole::TempSensitive, RoleEvidence::ByKind);
        assign(PartRole::StressSensitive, RoleEvidence::ByKind);
    }
    if component.kind.as_str() == "opamp" {
        assign(PartRole::Sensitive, RoleEvidence::ByKind);
    }
    if component.kind.as_str() == "antenna" {
        assign(PartRole::Sensitive, RoleEvidence::ByKind);
    }
    if is_switching_converter(component) || matches!(component.kind.as_str(), "buck" | "boost") {
        assign(PartRole::Noisy, RoleEvidence::ByKind);
    }
    roles
}

/// Whether a component is a crystal or oscillator.
#[must_use]
pub fn is_crystal(component: &Component) -> bool {
    let id = component
        .part
        .as_ref()
        .map_or_default(|part| part.id.0.to_ascii_lowercase());
    component.kind.as_str() == "crystal"
        || component.kind.as_str() == "oscillator"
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
