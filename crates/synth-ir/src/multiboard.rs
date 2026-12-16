// SPDX-License-Identifier: Apache-2.0

//! Multi-board co-design engine: multi-board system representation, inter-board pin mapping,
//! signal continuity checking, and cross-board diagnostic verification.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Severity};

use crate::board::{Board, ComponentId, Net, PinId};
use crate::power_domains::{PowerDomainKind, infer_power_domains};

/// Mapping definition connecting a single pin on one board to a pin on another board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterBoardPinMapping {
    pub from_board: String,
    pub from_refdes: String,
    pub from_pin: String,
    pub to_board: String,
    pub to_refdes: String,
    pub to_pin: String,
}

/// Structured validation report returned by multi-board system verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiBoardValidationResult {
    pub total_mappings: usize,
    pub matched_pins: usize,
    pub matching_percentage: f64,
    pub is_clean: bool,
    pub diagnostics: Vec<Diagnostic>,
}

/// Multi-board hardware system containing multiple sub-boards and inter-board header connections.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MultiBoardProject {
    pub name: String,
    pub boards: Vec<Board>,
    pub interboard_mappings: Vec<InterBoardPinMapping>,
}

impl MultiBoardProject {
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            boards: Vec::new(),
            interboard_mappings: Vec::new(),
        }
    }

    pub fn add_board(&mut self, board: Board) {
        self.boards.push(board);
    }

    pub fn add_mapping(&mut self, mapping: InterBoardPinMapping) {
        self.interboard_mappings.push(mapping);
    }

    /// Validate inter-board signal continuity, pinout alignment, and voltage compatibility.
    ///
    /// Beyond the original board/component existence check this verifies that
    /// each named pin exists, that the two pins carry the same signal name,
    /// that every pin of a mapped connector appears exactly once, and that the
    /// two pins sit in compatible voltage domains. It is a structural check of
    /// the mapping, not an electrical simulation.
    ///
    /// # Panics
    ///
    /// Never in practice: the `expect`s follow a check that both components exist.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn validate_multiboard_system(&self) -> MultiBoardValidationResult {
        let mut matched_pins = 0;
        let mut diagnostics = Vec::new();
        let domains: Vec<_> = self.boards.iter().map(infer_power_domains).collect();
        // (board name, refdes) -> pin ids used by a mapping, for the
        // connector coverage check.
        let mut used: BTreeMap<(String, String), Vec<PinId>> = BTreeMap::new();

        for mapping in &self.interboard_mappings {
            let from_b = self
                .boards
                .iter()
                .position(|b| b.name == mapping.from_board);
            let Some(from_index) = from_b else {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-001",
                        Severity::Error,
                        format!(
                            "Unknown source board '{}' in inter-board mapping",
                            mapping.from_board
                        ),
                    )
                    .build(),
                );
                continue;
            };
            let to_b = self.boards.iter().position(|b| b.name == mapping.to_board);
            let Some(to_index) = to_b else {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-001",
                        Severity::Error,
                        format!(
                            "Unknown target board '{}' in inter-board mapping",
                            mapping.to_board
                        ),
                    )
                    .build(),
                );
                continue;
            };

            let from_board = &self.boards[from_index];
            let to_board = &self.boards[to_index];
            let from_comp = from_board
                .components
                .iter()
                .find(|c| c.refdes == mapping.from_refdes);
            let to_comp = to_board
                .components
                .iter()
                .find(|c| c.refdes == mapping.to_refdes);

            if from_comp.is_none() {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-001",
                        Severity::Error,
                        format!(
                            "Unknown component '{}.{}' in mapping",
                            mapping.from_board, mapping.from_refdes
                        ),
                    )
                    .build(),
                );
                continue;
            }

            if to_comp.is_none() {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-001",
                        Severity::Error,
                        format!(
                            "Unknown component '{}.{}' in mapping",
                            mapping.to_board, mapping.to_refdes
                        ),
                    )
                    .build(),
                );
                continue;
            }

            let from_comp = from_comp.expect("checked");
            let to_comp = to_comp.expect("checked");
            let mut mapping_ok = true;

            let from_pin = pin_index(from_comp, &mapping.from_pin);
            if from_comp.part.is_some() && from_pin.is_none() {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-002",
                        Severity::Error,
                        format!(
                            "Unknown pin '{}' on '{}.{}' in mapping",
                            mapping.from_pin, mapping.from_board, mapping.from_refdes
                        ),
                    )
                    .build(),
                );
                mapping_ok = false;
            }
            let to_pin = pin_index(to_comp, &mapping.to_pin);
            if to_comp.part.is_some() && to_pin.is_none() {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-002",
                        Severity::Error,
                        format!(
                            "Unknown pin '{}' on '{}.{}' in mapping",
                            mapping.to_pin, mapping.to_board, mapping.to_refdes
                        ),
                    )
                    .build(),
                );
                mapping_ok = false;
            }

            if let (Some(from_pin), Some(to_pin)) = (from_pin, to_pin) {
                let from_net = net_at(from_board, from_comp.id, from_pin);
                let to_net = net_at(to_board, to_comp.id, to_pin);
                let from_domain = from_net.and_then(|net| domains[from_index].get(net.id));
                let to_domain = to_net.and_then(|net| domains[to_index].get(net.id));

                if let Some(reason) = signal_mismatch(
                    (from_comp, from_pin, from_net, from_domain),
                    (to_comp, to_pin, to_net, to_domain),
                ) {
                    diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-MULTIBOARD-003",
                            Severity::Error,
                            format!(
                                "Mapped pins '{}.{}.{}' and '{}.{}.{}' carry different signals: {reason}",
                                mapping.from_board,
                                mapping.from_refdes,
                                mapping.from_pin,
                                mapping.to_board,
                                mapping.to_refdes,
                                mapping.to_pin
                            ),
                        )
                        .build(),
                    );
                    mapping_ok = false;
                }

                if let Some(reason) = domain_conflict(from_domain, to_domain) {
                    diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-MULTIBOARD-005",
                            Severity::Error,
                            format!(
                                "Mapped pins '{}.{}.{}' and '{}.{}.{}' sit in incompatible voltage domains: {reason}",
                                mapping.from_board,
                                mapping.from_refdes,
                                mapping.from_pin,
                                mapping.to_board,
                                mapping.to_refdes,
                                mapping.to_pin
                            ),
                        )
                        .build(),
                    );
                    mapping_ok = false;
                }

                if from_comp
                    .part
                    .as_ref()
                    .is_some_and(|p| p.kind == "connector")
                {
                    used.entry((mapping.from_board.clone(), mapping.from_refdes.clone()))
                        .or_default()
                        .push(from_pin);
                }
                if to_comp.part.as_ref().is_some_and(|p| p.kind == "connector") {
                    used.entry((mapping.to_board.clone(), mapping.to_refdes.clone()))
                        .or_default()
                        .push(to_pin);
                }
            }

            if mapping_ok {
                matched_pins += 1;
            }
        }

        diagnostics.extend(self.coverage_diagnostics(&used));

        let total = self.interboard_mappings.len();
        #[allow(clippy::cast_precision_loss)]
        let pct = if total > 0 {
            (matched_pins as f64 / total as f64) * 100.0
        } else {
            100.0
        };

        let is_clean = diagnostics.is_empty();

        MultiBoardValidationResult {
            total_mappings: total,
            matched_pins,
            matching_percentage: pct,
            is_clean,
            diagnostics,
        }
    }

    /// Every pin of a connector used by a mapping must be mapped exactly once.
    ///
    /// Only connectors are checked: a mapping may legitimately name one pin of
    /// an IC without claiming to carry the rest of it.
    fn coverage_diagnostics(
        &self,
        used: &BTreeMap<(String, String), Vec<PinId>>,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        for ((board_name, refdes), pins) in used {
            let Some(board) = self.boards.iter().find(|b| &b.name == board_name) else {
                continue;
            };
            let Some(component) = board.components.iter().find(|c| &c.refdes == refdes) else {
                continue;
            };
            let Some(part) = component.part.as_ref() else {
                continue;
            };

            let mut seen = HashSet::new();
            for pin in pins {
                if !seen.insert(*pin) {
                    let name = part
                        .pins
                        .get(pin.0 as usize)
                        .map_or_else(|| pin.0.to_string(), |p| p.number.0.clone());
                    diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-MULTIBOARD-004",
                            Severity::Error,
                            format!(
                                "Pin {name} of '{board_name}.{refdes}' is mapped more than once"
                            ),
                        )
                        .build(),
                    );
                }
            }

            let missing: Vec<String> = part
                .pins
                .iter()
                .enumerate()
                .filter(|(index, _)| !seen.contains(&PinId(*index as u32)))
                .map(|(_, pin)| format!("{} ('{}')", pin.number.0, pin.name))
                .collect();
            if !missing.is_empty() {
                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-MULTIBOARD-004",
                        Severity::Error,
                        format!(
                            "{} pin(s) of '{board_name}.{refdes}' have no inter-board mapping: {}",
                            missing.len(),
                            missing.join(", ")
                        ),
                    )
                    .build(),
                );
            }
        }
        diagnostics
    }
}

fn pin_index(component: &crate::board::Component, pin: &str) -> Option<PinId> {
    let part = component.part.as_ref()?;
    // A pin number is exact. A name is accepted only when one pin has it:
    // connectors repeat names such as `GND`, and picking the first of them
    // would report the others as unmapped.
    if let Some(index) = part.pins.iter().position(|p| p.number.0 == pin) {
        return Some(PinId(index as u32));
    }
    let mut named = part
        .pins
        .iter()
        .enumerate()
        .filter(|(_, p)| p.name.eq_ignore_ascii_case(pin));
    match (named.next(), named.next()) {
        (Some((index, _)), None) => Some(PinId(index as u32)),
        _ => None,
    }
}

fn pin_name(component: &crate::board::Component, pin: PinId) -> Option<&str> {
    component
        .part
        .as_ref()?
        .pins
        .get(pin.0 as usize)
        .map(|p| p.name.as_str())
}

/// One side of a mapping: the component, the resolved pin, the net on that
/// pin (if any) and that net's inferred power domain.
type MappedPin<'a> = (
    &'a crate::board::Component,
    PinId,
    Option<&'a Net>,
    Option<&'a PowerDomainKind>,
);

/// Whether the two mapped pins carry different signals.
///
/// The nets on the pins decide, not the connector's own pin names: a generic
/// header names its pins `p1`..`pN` on both boards, so equal pin names say
/// nothing about what each board wires to them. Two rail or ground nets may be
/// named differently on each board (`+12V_LOGIC` against `+12V_B2B`), so those
/// are left to the voltage-domain check. A pin wired on one board and left
/// unconnected on the other is a mismatch. When neither pin is wired the
/// part's pin names are compared, as the only evidence there is.
fn signal_mismatch(from: MappedPin<'_>, to: MappedPin<'_>) -> Option<String> {
    let (from_comp, from_pin, from_net, from_domain) = from;
    let (to_comp, to_pin, to_net, to_domain) = to;
    match (from_net, to_net) {
        (Some(a), Some(b)) => {
            let is_supply = |domain: Option<&PowerDomainKind>| {
                matches!(
                    domain,
                    Some(PowerDomainKind::Rail { .. } | PowerDomainKind::Ground)
                )
            };
            if (is_supply(from_domain) && is_supply(to_domain))
                || a.auto_named
                || b.auto_named
                || a.name.eq_ignore_ascii_case(&b.name)
            {
                None
            } else {
                Some(format!("net '{}' against net '{}'", a.name, b.name))
            }
        }
        (Some(a), None) => Some(format!("net '{}' against an unconnected pin", a.name)),
        (None, Some(b)) => Some(format!("an unconnected pin against net '{}'", b.name)),
        (None, None) => {
            let a = pin_name(from_comp, from_pin)?;
            let b = pin_name(to_comp, to_pin)?;
            (!a.eq_ignore_ascii_case(b)).then(|| format!("pin '{a}' against pin '{b}'"))
        }
    }
}

/// Compare the inferred power domains of the nets at the two mapped pins.
///
/// Returns a human-readable reason when the domains cannot be the same
/// signal. Unknown domains are left alone: the check refuses to guess.
fn domain_conflict(from: Option<&PowerDomainKind>, to: Option<&PowerDomainKind>) -> Option<String> {
    let (from, to) = (from?, to?);
    #[allow(clippy::match_same_arms)]
    let mismatch = match (from, to) {
        (PowerDomainKind::Unknown, _) | (_, PowerDomainKind::Unknown) => false,
        (PowerDomainKind::Ground, PowerDomainKind::Ground) => false,
        (PowerDomainKind::Ground, _) | (_, PowerDomainKind::Ground) => true,
        (
            PowerDomainKind::Rail { nominal_v: a, .. },
            PowerDomainKind::Rail { nominal_v: b, .. },
        )
        | (
            PowerDomainKind::Rail { nominal_v: a, .. },
            PowerDomainKind::Signal {
                driven_voltage: Some(b),
                ..
            },
        )
        | (
            PowerDomainKind::Signal {
                driven_voltage: Some(a),
                ..
            },
            PowerDomainKind::Rail { nominal_v: b, .. },
        )
        | (
            PowerDomainKind::Signal {
                driven_voltage: Some(a),
                ..
            },
            PowerDomainKind::Signal {
                driven_voltage: Some(b),
                ..
            },
        ) => !voltage_close(*a, *b),
        _ => false,
    };
    mismatch.then(|| format!("{from:?} against {to:?}"))
}

fn net_at(board: &Board, component: ComponentId, pin: PinId) -> Option<&Net> {
    board
        .nets_containing(component, pin)
        .next()
        .map(|(_, net)| net)
}

fn voltage_close(a: f64, b: f64) -> bool {
    let largest = a.abs().max(b.abs());
    if largest < 0.05 {
        return true;
    }
    (a - b).abs() / largest <= 0.10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiboard_project_initialization() {
        let proj = MultiBoardProject::new("test_system");
        assert_eq!(proj.name, "test_system");
        assert!(proj.boards.is_empty());
    }
}
