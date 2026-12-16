// SPDX-License-Identifier: Apache-2.0

//! Deeper ERC (Phase 6): the configurable pin-type conflict table, the
//! voltage-domain checks that named rails make possible, protection
//! checks on external connectors, and the naming/label hygiene rules.
//!
//! These complement the rules in `lib.rs` rather than replacing them:
//! where a dedicated rule already owns a case with a better message
//! and a patch (power-output shorts, output collisions, no-connect
//! misuse), the generic table and these rules stay silent — see
//! [`PinConflictTable::owned_by_dedicated_rule`] and the per-rule docs.
//!
//! Every quantity used here comes from the registry (pin electrical
//! types and `voltage_*`/`operating_conditions`), from a declared rail
//! voltage (`power "+3V3" 3.3v`), or from a component `value`
//! (`parse_resistance`); nothing is invented. Where the data is absent
//! the rule declines to fire rather than guessing.

use std::collections::{BTreeMap, BTreeSet};
use synth_ir::current::{is_protection_part, part_supplies_a_rail, power_tree};

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_ir::{Board, ComponentId, NetId, PinId};
use synth_registry::{ElectricalType, Part, PinCapability};

use crate::config::{ErcConfig, PinConflictTable};
use crate::{ErcCategory, ErcRule, endpoint_has_any_capability};

// -----------------------------------------------------------------------------
// Shared helpers
// -----------------------------------------------------------------------------

/// Voltage domain map for the board, computed once per `check`.
type Domains = synth_ir::PowerDomainMap;

fn domains(board: &Board) -> Domains {
    synth_ir::infer_power_domains(board)
}

/// Nominal voltage of a net, from the inferred power domains.
fn net_voltage(domains: &Domains, net: NetId) -> Option<f64> {
    domains
        .get(net)
        .and_then(synth_ir::PowerDomainKind::nominal_voltage)
}

fn is_ground_net(domains: &Domains, net: &synth_ir::Net) -> bool {
    if domains
        .get(net.id)
        .is_some_and(synth_ir::PowerDomainKind::is_ground)
    {
        return true;
    }
    let lower = net.name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "gnd" | "vss" | "vssa" | "gnda" | "agnd" | "dgnd" | "ground" | "0v"
    ) || lower.starts_with("gnd")
        || lower.starts_with("vss")
}

fn is_rail_net(domains: &Domains, net: NetId) -> bool {
    domains
        .get(net)
        .is_some_and(synth_ir::PowerDomainKind::is_rail)
}

/// The single net a `(component, pin)` sits on, if any.
fn pin_net(board: &Board, component: ComponentId, pin: PinId) -> Option<NetId> {
    board
        .nets_containing(component, pin)
        .next()
        .map(|(id, _)| id)
}

/// True when the design declares this pin intentionally unused
/// (`no_connect U1.en`).
fn is_declared_no_connect(
    board: &Board,
    component: &synth_ir::Component,
    pin: &synth_registry::Pin,
) -> bool {
    board.no_connects.iter().any(|declared| {
        declared.refdes.eq_ignore_ascii_case(&component.refdes)
            && (declared.pin.eq_ignore_ascii_case(&pin.name)
                || declared.pin.eq_ignore_ascii_case(&pin.number.0))
    })
}

/// A component's positive supply voltage: the voltage of the net feeding
/// its first non-ground power-input pin. `None` when the rail's voltage
/// is unknown or the part has no power-input pin.
fn component_supply_v(
    board: &Board,
    domains: &Domains,
    component: &synth_ir::Component,
) -> Option<f64> {
    let part = component.part.as_ref()?;
    for (idx, pin) in part.pins.iter().enumerate() {
        if !matches!(pin.electrical_type, ElectricalType::PowerInput) {
            continue;
        }
        let lower = pin.name.to_ascii_lowercase();
        if matches!(lower.as_str(), "gnd" | "vss" | "vssa" | "ground")
            || lower.starts_with("gnd")
            || lower.starts_with("vss")
        {
            continue;
        }
        let net = pin_net(board, component.id, PinId(idx as u32))?;
        if let Some(v) = net_voltage(domains, net) {
            return Some(v);
        }
    }
    None
}

/// Only infer a logic level when every positive supply is accounted for
/// and they all agree. Some registry parts type GND as a power input.
fn logic_supply_v(
    board: &Board,
    domains: &Domains,
    component: &synth_ir::Component,
) -> Option<f64> {
    let mut supply = None;
    for (idx, pin) in component.part.as_ref()?.pins.iter().enumerate() {
        if pin.electrical_type != ElectricalType::PowerInput || looks_like_ground_name(&pin.name) {
            continue;
        }
        let net = pin_net(board, component.id, PinId(idx as u32))?;
        let synth_ir::PowerDomainKind::Rail { nominal_v, .. } = domains.get(net)? else {
            return None;
        };
        if supply.is_some_and(|v| v != *nominal_v) {
            return None;
        }
        supply = Some(*nominal_v);
    }
    supply
}

/// The highest possible logic high for POWER-005. A bidirectional pin
/// can drive even when the net has no known nominal operating voltage.
pub(crate) fn highest_logic_driver<'a>(
    board: &'a Board,
    domains: &Domains,
    net: &synth_ir::Net,
) -> Option<(&'a synth_ir::Component, &'a synth_registry::Pin, f64)> {
    // A muxed UART RX (e.g. ESP32-C3 RXD0) is a receiver when paired
    // with a dedicated transmitter. Elsewhere it can still drive as GPIO.
    let has_uart_tx = net.endpoints.iter().any(|ep| {
        board.pin(ep.component, ep.pin).is_some_and(|pin| {
            pin.electrical_type == ElectricalType::Output
                && pin.capabilities.contains(&PinCapability::UartTx)
        })
    });
    net.endpoints
        .iter()
        .filter_map(|ep| {
            let component = board.component(ep.component)?;
            let pin = board.pin(ep.component, ep.pin)?;
            match pin.electrical_type {
                ElectricalType::Output | ElectricalType::ThreeStatable => {}
                ElectricalType::Bidirectional => {
                    if has_uart_tx && pin.capabilities.contains(&PinCapability::UartRx) {
                        return None;
                    }
                }
                _ => return None,
            }
            // An absolute maximum is a tolerance, never a driven level.
            let high_v = match (&pin.drive, pin.voltage_nominal_v, pin.voltage_max_v) {
                (Some(drive), _, _) => drive.high_v,
                (_, Some(v), _) => v,
                (_, _, Some(_)) => return None,
                _ => logic_supply_v(board, domains, component)?,
            };
            Some((component, pin, high_v))
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
}

/// The other pin's net on a 2-pin part (given one of its pins).
pub(crate) fn other_pin_net(
    board: &Board,
    component: &synth_ir::Component,
    from: PinId,
) -> Option<NetId> {
    let part = component.part.as_ref()?;
    if part.pins.len() != 2 {
        return None;
    }
    let other = PinId(u32::from(from.0 == 0));
    pin_net(board, component.id, other)
}

/// A 2-pin component of `kind` bridging `net` to a known-voltage rail.
/// Returns `(resistor_component_id, rail_voltage)`.
fn pullup_on_net<'a>(
    board: &'a Board,
    domains: &Domains,
    net: NetId,
    kind: &str,
) -> Option<(&'a synth_ir::Component, f64)> {
    let target = board.net(net)?;
    for ep in &target.endpoints {
        let Some(component) = board.component(ep.component) else {
            continue;
        };
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if !part.kind.eq_ignore_ascii_case(kind) {
            continue;
        }
        let Some(other) = other_pin_net(board, component, ep.pin) else {
            continue;
        };
        if other == net {
            continue;
        }
        if is_rail_net(domains, other)
            && let Some(v) = net_voltage(domains, other)
        {
            return Some((component, v));
        }
    }
    None
}

/// The voltage a resistor divider presents at `net`, when the net is pulled
/// up to a rail through one resistor and down to ground through another.
///
/// [`pullup_on_net`] cannot tell a divider from a pull-up: it finds a
/// resistor whose far end sits on a rail and reports that rail's voltage. On
/// a divider that is never the voltage the pin sees. This is the same shape
/// the feedback exemption in [`PullupRailMismatchRule`] already forgives for
/// an adjustable regulator -- a divider from a 5 V rail to a 1.2 V reference
/// is not a 5 V pull-up -- and it arises again whenever a board monitors a
/// rail above its own logic level, which is the ordinary way to read a 12 V
/// input on a 3.3 V ADC pin.
///
/// Returns `None` for anything that is not exactly one readable resistor to a
/// rail and exactly one readable resistor to ground. A rule must not claim a
/// violation it cannot compute, and it must not clear one either, so the
/// caller keeps the conservative rail voltage in every other case.
///
/// "Exactly" is the whole guarantee. Keeping the last resistor found on each
/// side turned any resistor network with a branch to a rail and a branch to
/// ground into a two-resistor divider, and the arithmetic that followed was
/// about a circuit the board does not have -- which suppresses a real
/// overvoltage rather than reporting it. A third branch, a second resistor to
/// either side, or one whose value cannot be read all mean the same thing
/// here: this is not a divider that can be reasoned about from two values.
fn divider_output_v(board: &Board, domains: &Domains, net: NetId, rail_v: f64) -> Option<f64> {
    let target = board.net(net)?;
    let mut to_rail: Vec<f64> = Vec::new();
    let mut to_ground: Vec<f64> = Vec::new();
    for ep in &target.endpoints {
        let Some(component) = board.component(ep.component) else {
            continue;
        };
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if !part.kind.eq_ignore_ascii_case("resistor") {
            continue;
        }
        let Some(other_id) = other_pin_net(board, component, ep.pin) else {
            continue;
        };
        if other_id == net {
            continue;
        }
        let Some(other) = board.net(other_id) else {
            continue;
        };
        let to_ground_branch = is_ground_net(domains, other);
        if !to_ground_branch && !is_rail_net(domains, other_id) {
            // A resistor off to somewhere that is neither a rail nor ground
            // is a third branch, and the divider ratio is not two values any
            // more.
            return None;
        }
        // Read the value only once the branch is known to matter, and refuse
        // the whole network if it cannot be read: an unknown resistance in
        // the ladder is not a divider whose output can be computed.
        let ohms = component
            .value
            .as_deref()
            .and_then(crate::value::parse_resistance)?;
        if to_ground_branch {
            to_ground.push(ohms);
        } else {
            to_rail.push(ohms);
        }
    }
    let ([top], [bottom]) = (to_rail.as_slice(), to_ground.as_slice()) else {
        return None;
    };
    if top + bottom <= 0.0 {
        return None;
    }
    Some(rail_v * bottom / (top + bottom))
}

/// True when any component on `net` belongs to a protection family —
/// a TVS/ESD diode, a fused or reverse-polarity protected path.
fn net_has_protection(board: &Board, net: NetId) -> bool {
    let Some(target) = board.net(net) else {
        return false;
    };
    target.endpoints.iter().any(|ep| {
        // A transceiver's own on-chip ESD rating, which its description
        // often names, is not an external protection device.
        if crate::endpoint_has_any_capability(board, ep.component, ep.pin, &RS485_LINES) {
            return false;
        }
        board
            .component(ep.component)
            .and_then(|component| component.part.as_ref())
            .is_some_and(is_protection_part)
    })
}

/// The three prose fields of a diagnostic, grouped so [`net_diag`]
/// stays within the argument budget.
struct DiagText {
    title: &'static str,
    message: String,
    expected: String,
    found: String,
}

/// Emit a diagnostic anchored to a net's first endpoint.
fn net_diag(
    code: &str,
    severity: Severity,
    board: &Board,
    net: &synth_ir::Net,
    file: &str,
    text: DiagText,
) -> Diagnostic {
    let span = net
        .endpoints
        .first()
        .map_or(synth_diagnostics::Span::new(0, 0), |e| e.source_span);
    let mut b = DiagnosticBuilder::new(code, severity, text.title)
        .location(Location::from_span(file.to_string(), span))
        .expected(text.expected)
        .found(text.found)
        .message(text.message)
        .explanation_url(format!("synth.docs/diagnostics/{code}"));
    if let Some(component) = net
        .endpoints
        .first()
        .and_then(|e| board.component(e.component))
    {
        b = b.entity(synth_diagnostics::EntityRef::Component {
            id: component.refdes.clone(),
        });
    }
    b.build()
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-007 — pin-type conflict table
// -----------------------------------------------------------------------------

/// Configurable pin-to-pin conflict table, modelled on KiCad's ERC
/// matrix. Fires once per (net, type-pair) so a multi-drop bus does not
/// repeat the same finding per endpoint.
pub(crate) struct PinConflictRule {
    table: PinConflictTable,
}

impl PinConflictRule {
    #[must_use]
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            table: config.pin_conflicts.clone(),
        }
    }
}

impl ErcRule for PinConflictRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-007"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
            let pins: Vec<(usize, ElectricalType, String, synth_diagnostics::Span)> = net
                .endpoints
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let component = board.component(e.component)?;
                    let pin = board.pin(e.component, e.pin)?;
                    Some((
                        i,
                        pin.electrical_type,
                        component.describe_pin(&pin.name),
                        e.source_span,
                    ))
                })
                .collect();
            for (i, (_, ta, na, _)) in pins.iter().enumerate() {
                for (j, (_, tb, nb, span)) in pins.iter().enumerate() {
                    if j <= i {
                        continue;
                    }
                    if PinConflictTable::owned_by_dedicated_rule(*ta, *tb) {
                        continue;
                    }
                    let Some(severity) = self.table.severity(*ta, *tb) else {
                        continue;
                    };
                    // One finding per unordered type pair per net.
                    let mut key = (
                        crate::config::type_name(*ta).to_string(),
                        crate::config::type_name(*tb).to_string(),
                    );
                    if key.0 > key.1 {
                        key = (key.1, key.0);
                    }
                    if !seen.insert(key) {
                        continue;
                    }
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            severity,
                            "conflicting pin types on one net",
                        )
                        .location(Location::from_span(file.to_string(), *span))
                        .expected(format!(
                            "net `{}` to carry at most one driver of each type",
                            net.name
                        ))
                        .found(format!(
                            "net `{}` joins {na} ({}) and {nb} ({}), a `{}`/`{}` conflict",
                            net.name,
                            crate::config::type_name(*ta),
                            crate::config::type_name(*tb),
                            crate::config::type_name(*ta),
                            crate::config::type_name(*tb),
                        ))
                        .message(format!(
                            "`{}` and `{}` are both driving net `{}`; disable one driver or insert \
                             isolation (series resistor, buffer). Configure this pair in \
                             `[pin_conflicts]` to change the severity.",
                            crate::config::type_name(*ta),
                            crate::config::type_name(*tb),
                            net.name
                        ))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                    );
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-008 — pull-up rail above a device's operating voltage
// -----------------------------------------------------------------------------

/// A pull-up to a rail above the bus device's own VDD overstresses every
/// input on that net. `E-SYNTH-POWER-005` catches a rail above a pin's
/// *absolute maximum*; this catches the subtler case where the pull-up
/// merely exceeds the device's *nominal* supply, which is the usual
/// 5V-pull-up-on-a-3V3-bus mistake.
pub(crate) struct PullupRailMismatchRule {
    margin_v: f64,
}

impl PullupRailMismatchRule {
    #[must_use]
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            margin_v: config.pullup_margin_v,
        }
    }
}

impl ErcRule for PullupRailMismatchRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-008"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for net in &board.nets {
            let Some((resistor, rail_v)) = pullup_on_net(board, &domains, net.id, "resistor")
            else {
                continue;
            };
            // A divider is not a pull-up. When the net is also tied to ground
            // through a resistor, the pin sees the divided voltage, not the
            // rail's, and comparing the rail against the device's supply
            // condemns the ordinary way to monitor a rail above logic level.
            let applied_v = divider_output_v(board, &domains, net.id, rail_v).unwrap_or(rail_v);
            // Victim: a device pin on this net whose own supply we know.
            for ep in &net.endpoints {
                let Some(component) = board.component(ep.component) else {
                    continue;
                };
                if component.id == resistor.id {
                    continue;
                }
                let Some(pin) = board.pin(ep.component, ep.pin) else {
                    continue;
                };
                if !matches!(
                    pin.electrical_type,
                    ElectricalType::Input
                        | ElectricalType::Bidirectional
                        | ElectricalType::OpenDrainLow
                        | ElectricalType::OpenDrainHigh
                ) {
                    continue;
                }
                // A regulator's feedback pin is not a bus device being pulled
                // up. The divider from the output rail to `fb` is how an
                // adjustable regulator is told what to produce, so the two
                // voltages this rule compares are the divider's own two ends:
                // on a 5 V buck with a 1.2 V reference it reads as "a 5.0 V
                // pull-up on a 1.2 V device" and condemns the circuit that
                // sets the rail it is measuring against.
                if pin
                    .capabilities
                    .contains(&synth_registry::PinCapability::Feedback)
                {
                    continue;
                }
                // A pin that states what it tolerates is the authority on
                // what it tolerates. A high-side current monitor runs from
                // 3.3 V and specifies 26 V common mode on its sense inputs;
                // a 5 V-tolerant input on a 3.3 V part is the same shape.
                // Comparing the rail against the device's *supply* condemns
                // both, which is why the pin's own rating comes first.
                //
                // And the rating is about the pin, so it is compared against
                // what reaches the pin. Comparing the *rail* instead undoes
                // the divider this rule just computed: 12 V divided to 4 V on
                // a 5 V-tolerant input was still reported, because 12 V > 5 V,
                // while the pin was inside its rating the whole time.
                if pin.voltage_max_v.is_some_and(|max| applied_v <= max) {
                    continue;
                }
                let Some(device_v) = component_supply_v(board, &domains, component) else {
                    continue;
                };
                if applied_v > device_v + self.margin_v {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Error,
                            "pull-up rail exceeds the bus device's supply",
                        )
                        .location(Location::from_span(file.to_string(), ep.source_span))
                        .expected(format!(
                            "a pull-up on net `{}` at or below {device_v:.1}V (the supply of {})",
                            net.name,
                            component.describe()
                        ))
                        .found(format!(
                            "pull-up {} to a {rail_v:.1}V rail on net `{}`, presenting \
                             {applied_v:.1}V to {} running at {device_v:.1}V",
                            resistor.describe(),
                            net.name,
                            component.describe_pin(&pin.name),
                        ))
                        .message(format!(
                            "pull net `{}` up to {device_v:.1}V instead, divide it down, or \
                             level-shift it; {applied_v:.1}V will forward-bias the input \
                             protection of {}",
                            net.name,
                            component.describe()
                        ))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                    );
                    break; // one finding per net
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-012 — connector/discrete outside its operating envelope
// -----------------------------------------------------------------------------

/// A connector, diode or transistor sitting on a declared power rail the
/// board runs outside the envelope its registry entry declares. The part
/// kinds in scope are the ones a Class-A review carries ratings for: they
/// pass current and stand off voltage rather than regulating it, and none
/// of the other power rules asks about them — `E-SYNTH-POWER-008` looks at
/// pull-ups, `009` at regulator inputs, `010` at regulator budgets. A part
/// without `operating_conditions` has nothing declared to violate, so it
/// stays out of the rule rather than being guessed at.
fn part_is_zener(part: &Part) -> bool {
    let id = part.id.as_str().to_ascii_lowercase();
    let description = part
        .description
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mpn = part.mpn.as_deref().unwrap_or_default().to_ascii_lowercase();
    id.contains("zener")
        || description.contains("zener")
        || mpn.contains("zener")
        || mpn.starts_with("bzt52")
}

pub(crate) struct OperatingEnvelopeRule;

impl OperatingEnvelopeRule {
    /// Whether this part is one the rule judges. The declared envelope is
    /// load-bearing documentation (a 12 V input through a 5 V-rated
    /// connector is the failure that started the check), so only the kinds
    /// a review actually rates are compared.
    fn in_scope(part: &Part) -> bool {
        // A zener's inverse breakdown voltage is its function, not a rail it
        // must stand off: D9 on the protected power entry clamps a gate at a
        // rail the diode is meant to exceed.
        if part_is_zener(part) {
            return false;
        }
        matches!(
            part.kind.to_ascii_lowercase().as_str(),
            "connector" | "diode" | "transistor"
        )
    }

    /// The rail a pin of `component` sits on, as the rule sees it: a net
    /// with a declared (or inferred) rail voltage. Ground is not a rail.
    fn overstressed(
        board: &Board,
        domains: &Domains,
        currents: &BTreeMap<NetId, synth_ir::current::RailCurrent>,
        component: &synth_ir::Component,
        part: &Part,
    ) -> Option<(String, bool)> {
        for (idx, _pin) in part.pins.iter().enumerate() {
            // One floating pin must not end the scan: a later connected pin
            // can still be overstressed.
            let Some(net_id) = pin_net(board, component.id, PinId(idx as u32)) else {
                continue;
            };
            let Some(net) = board.net(net_id) else {
                continue;
            };
            if !is_rail_net(domains, net_id) {
                continue;
            }
            // Voltage: the rail's nominal voltage above the part's declared
            // maximum is the overstress the review asks about.
            if let Some(rail_v) = net_voltage(domains, net_id)
                && let Some(max_v) = part
                    .operating_conditions
                    .as_ref()
                    .and_then(|oc| oc.max_voltage_v)
                && rail_v > max_v + 1e-6
            {
                return Some((format!("a {rail_v:.1}V rail"), false));
            }
            // Current: a rail whose declared budget exceeds the part's
            // declared maximum. The budget is the netclass `current` the
            // board declares for the rail's nets; a rail without one has no
            // budget to exceed.
            let current_capacity = part_current_capacity_ma(board, component, part, net_id);
            let current_capacity_ma = current_capacity.map(|capacity| capacity.ma);
            if let Some(budget_ma) = current_budget_ma(board, net)
                && current_capacity_ma.is_some_and(|capacity| budget_ma > capacity + 1e-6)
            {
                return Some((format!("a rail with a {budget_ma:.0}mA budget"), false));
            }
            // A declared budget describes what the copper/connector is
            // expected to carry. Also compare its rating with the demand
            // calculated from the populated downstream power tree so an
            // omitted netclass budget cannot hide a proven overload.
            if let (Some(max_ma), Some(current)) = (current_capacity_ma, currents.get(&net_id))
                && current.ma > max_ma + 1e-6
            {
                let rating_basis = current_capacity.map_or_else(
                    || format!("a {max_ma:.0}mA part rating"),
                    |capacity| capacity.basis(part),
                );
                return Some((
                    format!(
                        "a rail carrying {:.0}mA against a {max_ma:.0}mA capacity from {rating_basis}",
                        current.ma,
                    ),
                    true,
                ));
            }
        }
        None
    }
}

/// The declared current budget, in mA, of the netclass a rail's net joins.
fn current_budget_ma(board: &Board, net: &synth_ir::Net) -> Option<f64> {
    let class = net.netclass.as_deref()?;
    board
        .netclasses
        .iter()
        .find(|c| c.name == class)
        .and_then(|c| c.current)
        .map(synth_ir::Current::to_amps)
        .map(|amps| amps * 1000.0)
}

/// The current limit for a component on one rail. A registry-level part
/// maximum is an overall limit; a platform contact rating scales with the
/// number of its explicitly power-typed contacts connected in parallel on
/// this rail. When both are present, the lower evidenced limit applies.
#[derive(Clone, Copy)]
struct CurrentCapacity {
    ma: f64,
    contacts: usize,
    uses_contact_rating: bool,
}

impl CurrentCapacity {
    fn basis(self, part: &Part) -> String {
        let per_contact = part
            .provenance
            .as_ref()
            .and_then(|provenance| provenance.platform.as_ref())
            .and_then(|platform| platform.contact_current_max_ma)
            .unwrap_or_default();
        if self.uses_contact_rating {
            format!(
                "{} parallel contacts rated {per_contact:.0}mA each",
                self.contacts
            )
        } else {
            format!("a {:.0}mA part rating", self.ma)
        }
    }
}

fn part_current_capacity_ma(
    board: &Board,
    component: &synth_ir::Component,
    part: &Part,
    net: NetId,
) -> Option<CurrentCapacity> {
    let overall = part
        .operating_conditions
        .as_ref()
        .and_then(|conditions| conditions.max_current_ma);
    let per_contact = part
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.platform.as_ref())
        .and_then(|platform| platform.contact_current_max_ma);
    let contact_count = part
        .pins
        .iter()
        .enumerate()
        .filter(|(index, pin)| {
            matches!(
                pin.electrical_type,
                ElectricalType::PowerInput | ElectricalType::PowerOutput
            ) && pin_net(board, component.id, PinId(*index as u32)) == Some(net)
        })
        .count();
    let contact_capacity = if contact_count == 0 {
        None
    } else {
        per_contact.and_then(|rating| {
            u32::try_from(contact_count)
                .ok()
                .map(|count| rating * f64::from(count))
        })
    };
    match (overall, contact_capacity) {
        (Some(a), Some(b)) => Some(CurrentCapacity {
            ma: a.min(b),
            contacts: contact_count,
            uses_contact_rating: b <= a,
        }),
        (Some(a), None) => Some(CurrentCapacity {
            ma: a,
            contacts: contact_count,
            uses_contact_rating: false,
        }),
        (None, Some(b)) => Some(CurrentCapacity {
            ma: b,
            contacts: contact_count,
            uses_contact_rating: true,
        }),
        (None, None) => None,
    }
}

impl ErcRule for OperatingEnvelopeRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-012"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let currents = power_tree(board).currents;
        let mut out = Vec::new();
        for component in &board.components {
            if component.dnp {
                continue;
            }
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let has_contact_rating = part
                .provenance
                .as_ref()
                .and_then(|provenance| provenance.platform.as_ref())
                .and_then(|platform| platform.contact_current_max_ma)
                .is_some();
            if !Self::in_scope(part) || (part.operating_conditions.is_none() && !has_contact_rating)
            {
                continue;
            }
            let Some((what, estimated)) =
                Self::overstressed(board, &domains, &currents, component, part)
            else {
                continue;
            };
            let conditions = part.operating_conditions.as_ref();
            let declared = format!(
                "{}–{}V, {}mA",
                conditions
                    .and_then(|conditions| conditions.min_voltage_v)
                    .map_or("?".to_string(), |v| format!("{v:.1}")),
                conditions
                    .and_then(|conditions| conditions.max_voltage_v)
                    .map_or("?".to_string(), |v| format!("{v:.1}")),
                conditions
                    .and_then(|conditions| conditions.max_current_ma)
                    .map_or("?".to_string(), |ma| format!("{ma:.0}"))
            );
            let mut b = DiagnosticBuilder::new(
                if estimated {
                    "W-SYNTH-POWER-020"
                } else {
                    self.code()
                },
                if estimated {
                    Severity::Warning
                } else {
                    Severity::Error
                },
                "part operated outside its declared operating envelope",
            )
            .location(Location::from_span(file.to_string(), component.source_span))
            .expected(format!(
                "every declared power rail reaching {} to sit inside its envelope {declared}",
                component.describe()
            ))
            .found(format!(
                "{} is placed where {what} reaches it",
                component.describe()
            ))
            .message(format!(
                "the envelope {} declares is {declared}, but {what} runs through it; \
                 move the part to a rail inside its envelope or pick a part rated for it",
                component.describe()
            ))
            .explanation_url(format!(
                "synth.docs/diagnostics/{}",
                if estimated {
                    "W-SYNTH-POWER-020"
                } else {
                    self.code()
                }
            ));
            b = b.entity(synth_diagnostics::EntityRef::Component {
                id: component.refdes.clone(),
            });
            out.push(b.build());
        }
        out
    }
}

/// The pin `E-SYNTH-POWER-009` judges on a part that makes a supply: the first
/// power input that is not ground. `018` leaves its wire alone so that a chip
/// with its own regulator is not reported twice for one wire.
fn regulator_input(part: &Part) -> Option<(usize, &synth_registry::Pin)> {
    if !part
        .pins
        .iter()
        .any(|p| p.electrical_type == ElectricalType::PowerOutput)
    {
        return None;
    }
    part.pins.iter().enumerate().find(|(_, p)| {
        p.electrical_type == ElectricalType::PowerInput
            && !matches!(
                p.name.to_ascii_lowercase().as_str(),
                "gnd" | "vss" | "vssa" | "ground"
            )
    })
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-018 — a chip's supply outside its operating range
// -----------------------------------------------------------------------------

/// A chip powered from a rail outside the range its registry entry declares:
/// above it, it is damaged; below it, it does not start. `009` asks this of a
/// regulator's input and `012` of connectors, diodes and transistors; nothing
/// asked it of the chips themselves, so a USB VBUS wired straight to a 3.3 V
/// microcontroller passed.
pub(crate) struct ChipSupplyRangeRule;

impl ChipSupplyRangeRule {
    /// The kinds other rules judge, and parts that have no supply of their own.
    fn in_scope(part: &Part) -> bool {
        !matches!(
            part.kind.to_ascii_lowercase().as_str(),
            "regulator"
                | "connector"
                | "diode"
                | "transistor"
                | "mosfet"
                | "resistor"
                | "capacitor"
                | "inductor"
                | "ferrite"
                | "fuse"
                | "crystal"
                | "oscillator"
                | "led"
                | "switch"
                | "battery"
                | "testpoint"
                | "mechanical"
        )
    }

    /// What is wrong with a chip's supplies, given each power pin and its
    /// rail: `(pin, rail, limit, too_high)`.
    ///
    /// Too high is judged pin by pin, against the pin's own maximum when it
    /// has one (the nRF52840's `vbus` is made for 5 V) and the chip's
    /// otherwise. Too low is judged on the chip's highest supply: a chip
    /// starts when its main supply is in range, and its I/O, logic or core
    /// pins (an MPU6050's `vlogic` at 1.8 V) may sit lower.
    fn outside<'p>(
        part: &Part,
        supplies: &[(&'p synth_registry::Pin, f64)],
    ) -> Option<(&'p synth_registry::Pin, f64, f64, bool)> {
        let conditions = part.operating_conditions.as_ref();
        for &(pin, rail_v) in supplies {
            if let Some(max_v) = pin
                .voltage_max_v
                .or_else(|| conditions.and_then(|oc| oc.max_voltage_v))
                && rail_v > max_v + 1e-6
            {
                return Some((pin, rail_v, max_v, true));
            }
        }
        let min_v = conditions.and_then(|oc| oc.min_voltage_v)?;
        let &(pin, rail_v) = supplies.iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        (rail_v < min_v - 1e-6).then_some((pin, rail_v, min_v, false))
    }
}

impl ErcRule for ChipSupplyRangeRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-018"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if component.dnp || !Self::in_scope(part) {
                continue;
            }
            // The wire 009 judges, through any pin on it: one report per wire.
            let judged = regulator_input(part)
                .and_then(|(idx, _)| pin_net(board, component.id, PinId(idx as u32)));
            let supplies: Vec<_> = part
                .pins
                .iter()
                .enumerate()
                .filter(|(_, pin)| pin.electrical_type == ElectricalType::PowerInput)
                .filter_map(|(idx, pin)| {
                    let net = pin_net(board, component.id, PinId(idx as u32))?;
                    if judged == Some(net) || !is_rail_net(&domains, net) {
                        return None;
                    }
                    Some((pin, net_voltage(&domains, net)?, net))
                })
                .collect();
            let rails: Vec<_> = supplies.iter().map(|&(pin, v, _)| (pin, v)).collect();
            let Some((pin, rail_v, limit_v, too_high)) = Self::outside(part, &rails) else {
                continue;
            };
            let net = supplies
                .iter()
                .find(|(p, _, _)| std::ptr::eq(*p, pin))
                .map(|&(_, _, net)| net)
                .expect("the pin judged is one of the supplies");
            let net_name = board.net(net).map_or("?", |n| n.name.as_str());
            let (summary, direction, effect) = if too_high {
                (
                    "chip supply above its maximum",
                    "above the",
                    "it would be damaged",
                )
            } else {
                (
                    "chip supply below its minimum",
                    "below the",
                    "it would not start",
                )
            };
            let mut b = DiagnosticBuilder::new(self.code(), Severity::Error, summary)
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(format!(
                    "{} to be supplied {} {limit_v:.2}V or {}",
                    component.describe_pin(&pin.name),
                    if too_high { "at" } else { "with at least" },
                    if too_high { "less" } else { "more" },
                ))
                .found(format!(
                    "net `{net_name}` gives {} {rail_v:.2}V",
                    component.describe_pin(&pin.name)
                ))
                .message(format!(
                    "{} gets {rail_v:.2}V on `{}`, {direction} {limit_v:.2}V its datasheet allows, so {effect}; \
                     supply it from a rail inside its range, through a regulator if need be",
                    component.describe(),
                    pin.name
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()));
            b = b.entity(synth_diagnostics::EntityRef::Component {
                id: component.refdes.clone(),
            });
            out.push(b.build());
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-009 — regulator input outside its operating range
// -----------------------------------------------------------------------------

/// A regulator fed from a rail outside the input range its registry entry
/// declares (`operating_conditions.min_voltage_v`/`max_voltage_v`).
pub(crate) struct RegulatorInputRangeRule;

impl ErcRule for RegulatorInputRangeRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-009"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let Some(conditions) = part.operating_conditions.as_ref() else {
                continue;
            };
            let Some((idx, pin)) = regulator_input(part) else {
                continue;
            };
            let Some(net) = pin_net(board, component.id, PinId(idx as u32)) else {
                continue;
            };
            let Some(v_in) = net_voltage(&domains, net) else {
                continue;
            };
            let too_low = conditions
                .min_voltage_v
                .is_some_and(|min| v_in < min - 1e-6);
            let too_high = conditions
                .max_voltage_v
                .is_some_and(|max| v_in > max + 1e-6);
            if !(too_low || too_high) {
                continue;
            }
            let range = format!(
                "{}–{}V",
                conditions
                    .min_voltage_v
                    .map_or("?".to_string(), |v| format!("{v:.1}")),
                conditions
                    .max_voltage_v
                    .map_or("?".to_string(), |v| format!("{v:.1}"))
            );
            let direction = if too_low { "below" } else { "above" };
            let mut b = DiagnosticBuilder::new(
                self.code(),
                Severity::Error,
                "regulator input outside its operating range",
            )
            .location(Location::from_span(file.to_string(), component.source_span))
            .expected(format!(
                "the input rail of {} to sit inside its declared range {range}",
                component.describe()
            ))
            .found(format!(
                "net `{}` supplies {v_in:.1}V to {}, whose input range is {range}",
                board.net(net).map_or("?", |n| n.name.as_str()),
                component.describe_pin(&pin.name),
            ))
            .message(format!(
                "the rail feeding {} is {v_in:.1}V, {direction} the {range} its datasheet allows; \
                 change the source rail or pick a regulator rated for {v_in:.1}V",
                component.describe()
            ))
            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()));
            b = b.entity(synth_diagnostics::EntityRef::Component {
                id: component.refdes.clone(),
            });
            out.push(b.build());
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-010 — load current above the regulator's maximum
// -----------------------------------------------------------------------------

/// Compares each regulator output with the known demand across its complete
/// downstream power tree, including child regulator loads and conversion loss.
pub(crate) struct PowerBudgetRule {
    headroom_pct: f64,
}

impl PowerBudgetRule {
    #[must_use]
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            headroom_pct: config.power_budget_headroom_pct,
        }
    }
}

/// Rejects circular startup dependencies declared by typed power-good and
/// enable pins. Timing and signal polarity still require electrical data.
pub(crate) struct PowerSequenceRule;

impl ErcRule for PowerSequenceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-019"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut graph: BTreeMap<ComponentId, BTreeSet<ComponentId>> = BTreeMap::new();
        for net in &board.nets {
            let mut power_good = BTreeSet::new();
            let mut enables = BTreeSet::new();
            for endpoint in &net.endpoints {
                if board
                    .component(endpoint.component)
                    .is_none_or(|component| component.dnp)
                {
                    continue;
                }
                let Some(pin) = board.pin(endpoint.component, endpoint.pin) else {
                    continue;
                };
                if pin.capabilities.contains(&PinCapability::PowerGood) {
                    power_good.insert(endpoint.component);
                }
                if pin.capabilities.contains(&PinCapability::PowerEnable) {
                    enables.insert(endpoint.component);
                }
            }
            for source in &power_good {
                graph
                    .entry(*source)
                    .or_default()
                    .extend(enables.iter().copied());
            }
        }

        let mut visited = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut path = Vec::new();
        for node in graph.keys().copied() {
            if let Some(cycle) = sequence_cycle(node, &graph, &mut visited, &mut active, &mut path)
            {
                let refs = cycle
                    .iter()
                    .filter_map(|id| board.component(*id).map(|c| c.refdes.as_str()))
                    .collect::<Vec<_>>();
                let Some(first) = cycle.first().and_then(|id| board.component(*id)) else {
                    continue;
                };
                return vec![
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "power-good and enable pins form a startup cycle",
                    )
                    .location(Location::from_span(file.to_string(), first.source_span))
                    .expected("a directed acyclic power startup dependency")
                    .found(refs.join(" -> "))
                    .message("each regulator in the cycle waits for another rail that cannot become good until it is enabled")
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                ];
            }
        }
        Vec::new()
    }
}

fn sequence_cycle(
    node: ComponentId,
    graph: &BTreeMap<ComponentId, BTreeSet<ComponentId>>,
    visited: &mut BTreeSet<ComponentId>,
    active: &mut BTreeSet<ComponentId>,
    path: &mut Vec<ComponentId>,
) -> Option<Vec<ComponentId>> {
    if active.contains(&node) {
        let start = path.iter().position(|item| *item == node)?;
        let mut cycle = path[start..].to_vec();
        cycle.push(node);
        return Some(cycle);
    }
    if !visited.insert(node) {
        return None;
    }
    active.insert(node);
    path.push(node);
    for next in graph.get(&node).into_iter().flatten() {
        if let Some(cycle) = sequence_cycle(*next, graph, visited, active, path) {
            return Some(cycle);
        }
    }
    path.pop();
    active.remove(&node);
    None
}

impl ErcRule for PowerBudgetRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-010"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    #[allow(clippy::too_many_lines)]
    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let tree = power_tree(board);
        for regulator in &board.components {
            if regulator.dnp {
                continue;
            }
            let Some(part) = regulator.part.as_ref() else {
                continue;
            };
            if !part.kind.eq_ignore_ascii_case("regulator") && !part_supplies_a_rail(part) {
                continue;
            }
            let max_ma = part
                .operating_conditions
                .as_ref()
                .and_then(|conditions| conditions.max_current_ma);
            for rail in tree
                .regulator_outputs
                .get(&regulator.id)
                .into_iter()
                .flatten()
            {
                let Some(current) = tree.currents.get(rail) else {
                    continue;
                };
                let total_ma = current.ma;
                let Some(max_ma) = max_ma else {
                    // A missing current rating is actionable only when the
                    // topology confirms this part sources an output rail.
                    let has_output_capability = part.pins.iter().any(|pin| {
                        pin.electrical_type == ElectricalType::PowerOutput
                            || pin.capabilities.contains(&PinCapability::SwitchNode)
                    });
                    if !part.kind.eq_ignore_ascii_case("regulator") || !has_output_capability {
                        continue;
                    }
                    let Some(net) = board.net(*rail) else {
                        continue;
                    };
                    let breakdown = current
                        .draws
                        .iter()
                        .map(|(who, ma)| format!("{who} {ma:.0}mA"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push(
                        DiagnosticBuilder::new(
                            "W-SYNTH-POWER-021",
                            Severity::Warning,
                            "regulator current capability is unknown",
                        )
                        .location(Location::from_span(file.to_string(), regulator.source_span))
                        .expected(format!(
                            "a qualified current rating for {}",
                            regulator.describe()
                        ))
                        .found(format!(
                            "{total_ma:.0}mA known demand on `{}`: {breakdown}",
                            net.name
                        ))
                        .message(format!(
                            "the downstream power tree draws {total_ma:.0}mA from `{}`, but {} has no declared maximum current; this load is unverified",
                            net.name,
                            regulator.describe()
                        ))
                        .explanation_url("synth.docs/diagnostics/W-SYNTH-POWER-021")
                        .entity(synth_diagnostics::EntityRef::Component {
                            id: regulator.refdes.clone(),
                        })
                        .build(),
                    );
                    continue;
                };
                let budget = max_ma * (1.0 - self.headroom_pct / 100.0);
                if total_ma <= budget + 1e-6 {
                    continue;
                }
                let Some(net) = board.net(*rail) else {
                    continue;
                };
                let breakdown = current
                    .draws
                    .iter()
                    .map(|(who, ma)| format!("{who} {ma:.0}mA"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut b = DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "rail load exceeds the regulator's current limit",
                )
                .location(Location::from_span(file.to_string(), regulator.source_span))
                .expected(format!(
                    "the load on `{}` to stay at or below {max_ma:.0}mA ({}'s maximum)",
                    net.name,
                    regulator.describe()
                ))
                .found(format!(
                    "{total_ma:.0}mA drawn on `{}` across the downstream power tree: {breakdown}",
                    net.name
                ))
                .message(format!(
                    "the downstream loads on `{}` require {total_ma:.0}mA against a {max_ma:.0}mA regulator; add \
                     headroom, split the rail, or choose a higher-current regulator",
                    net.name
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .smt_constraint(format!("(assert (<= rail_current_ma {max_ma:.0}))"));
                b = b.entity(synth_diagnostics::EntityRef::Component {
                    id: regulator.refdes.clone(),
                });
                out.push(b.build());
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-008 — floating control input on a used part
// -----------------------------------------------------------------------------

/// An unconnected `input` pin on a part that is otherwise in use. A
/// floating CMOS input sits at an undefined level and draws crowbar
/// current, so it must be tied off or explicitly no-connect. This is
/// blocking: an unconnected enable leaves a regulator off, and an
/// unconnected logic input takes whatever the noise says. Only
/// non-`required` pins reach here, so `E-SYNTH-CONNECT-001` still owns
/// the required-power/control cases.
pub(crate) struct FloatingCmosInputRule;

/// Component kinds whose unconnected inputs are a real hazard (as opposed
/// to a connector pin or a passive terminal, which floats harmlessly).
const ACTIVE_KINDS: [&str; 11] = [
    "mcu",
    "ic",
    "logic",
    "gate",
    "opamp",
    "comparator",
    "buffer",
    "inverter",
    "flip_flop",
    "memory",
    "regulator",
];

impl ErcRule for FloatingCmosInputRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-008"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if !ACTIVE_KINDS
                .iter()
                .any(|k| part.kind.eq_ignore_ascii_case(k))
            {
                continue;
            }
            // Only flag a part that is actually used: a wholly
            // unconnected part is `E-SYNTH-CONNECT-006`'s story.
            let used = board
                .nets
                .iter()
                .any(|net| net.endpoints.iter().any(|e| e.component == component.id));
            if !used {
                continue;
            }
            for (idx, pin) in part.pins.iter().enumerate() {
                if pin.electrical_type != ElectricalType::Input || pin.required {
                    continue;
                }
                // Reset and boot pins have their own rules with a better fix
                // (wire the strap); reporting them here too would make an
                // agent apply a no-connect and a wire to one pin.
                if pin.capabilities.contains(&PinCapability::Reset)
                    || pin.capabilities.contains(&PinCapability::BootMode)
                {
                    continue;
                }
                let pid = PinId(idx as u32);
                if board.nets_containing(component.id, pid).next().is_some() {
                    continue;
                }
                if is_declared_no_connect(board, component, pin) {
                    continue;
                }
                // An input the part pulls inside, by its datasheet, does not float.
                if pin.internal_pull.is_some() {
                    continue;
                }
                // A warning while most registry parts do not yet say which
                // inputs a datasheet allows to be left open (`internal_pull`).
                // Blocking here would make `no_connect` the only way out, and
                // that marker fixes nothing on an input that really floats.
                let builder = DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "floating control input",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(format!(
                    "{} to be driven or tied to a rail",
                    component.describe_pin(&pin.name)
                ))
                .found(format!(
                    "input {} is unconnected on a part that is otherwise in use",
                    component.describe_pin(&pin.name)
                ))
                .message(format!(
                    "a floating control input is undefined (a CMOS input draws crowbar current, an \
                     enable leaves the part off); tie {} to a rail (directly or through a \
                     resistor) or drive it. A no-connect marker does not stop an input from \
                     floating: use it only for an input the part's datasheet allows to be left \
                     open (an internal pull-up or pull-down), and say so in a comment",
                    component.describe_pin(&pin.name)
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()));
                out.push(builder.build());
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-010 — dangling passive terminal
// -----------------------------------------------------------------------------

/// A two-terminal passive with exactly one terminal on a net. The part is
/// in the schematic and the layout but not in the circuit: the status LED
/// whose anode reaches nothing, or the divider resistor whose free end
/// was meant to reach EN.
pub(crate) struct DanglingPassiveRule;

/// Two-terminal kinds where one floating terminal always means the part
/// is electrically absent: an inductor, ferrite bead (an `inductor`), fuse or
/// crystal with one end open carries no current or does not oscillate. A
/// switch or jumper can legitimately have one side unused; these cannot.
const TWO_TERMINAL_KINDS: [&str; 7] = [
    "resistor",
    "capacitor",
    "led",
    "diode",
    "inductor",
    "fuse",
    "crystal",
];

impl ErcRule for DanglingPassiveRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-010"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            // A do-not-populate footprint option with one end wired is a common,
            // legitimate tuning pattern; it is not in the circuit on purpose.
            if component.dnp
                || part.pins.len() != 2
                || !TWO_TERMINAL_KINDS
                    .iter()
                    .any(|k| part.kind.eq_ignore_ascii_case(k))
            {
                continue;
            }
            let mut connected = None;
            let mut dangling = None;
            for idx in 0..2 {
                let pin_idx = PinId(idx);
                match pin_net(board, component.id, pin_idx) {
                    Some(net) => connected = Some((pin_idx, net)),
                    None => dangling = Some(pin_idx),
                }
            }
            // Zero connected terminals is E-SYNTH-CONNECT-006's story.
            let (Some((wired_idx, wired_net)), Some(dangling_idx)) = (connected, dangling) else {
                continue;
            };
            let dangling_pin = &part.pins[dangling_idx.0 as usize];
            let wired_pin = &part.pins[wired_idx.0 as usize];
            let wired_net = board.net(wired_net).map_or("a net", |n| n.name.as_str());
            out.push(
                DiagnosticBuilder::new(self.code(), Severity::Warning, "dangling passive terminal")
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected(format!(
                        "both terminals of {} to be wired",
                        component.refdes
                    ))
                    .found(format!(
                        "{} is on no net while {} is on `{wired_net}`",
                        component.describe_pin(&dangling_pin.name),
                        component.describe_pin(&wired_pin.name),
                    ))
                    .message(format!(
                        "{} is a two-terminal part with one terminal floating, so it carries no \
                     current; connect the terminal or remove the part",
                        component.refdes
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-009 — open-drain net with no pull-up
// -----------------------------------------------------------------------------

/// An open-drain / open-collector output needs a pull-up to reach a high
/// level. `E-SYNTH-I2C-002` owns the I²C case (its pull-up is a protocol
/// requirement); this covers every other open-drain bus.
pub(crate) struct OpenDrainPullupRule {
    severity: Severity,
}

impl OpenDrainPullupRule {
    #[must_use]
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            severity: config.open_drain_no_pullup,
        }
    }
}

impl ErcRule for OpenDrainPullupRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-009"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for net in &board.nets {
            let open_drains: Vec<(&synth_ir::Component, &synth_registry::Pin)> = net
                .endpoints
                .iter()
                .filter_map(|e| {
                    let component = board.component(e.component)?;
                    let pin = board.pin(e.component, e.pin)?;
                    matches!(
                        pin.electrical_type,
                        ElectricalType::OpenDrainLow | ElectricalType::OpenDrainHigh
                    )
                    .then_some((component, pin))
                })
                .collect();
            if open_drains.is_empty() {
                continue;
            }
            // I²C is covered by E-SYNTH-I2C-002.
            let is_i2c = net.endpoints.iter().any(|e| {
                endpoint_has_any_capability(
                    board,
                    e.component,
                    e.pin,
                    &[
                        synth_registry::PinCapability::I2cSda,
                        synth_registry::PinCapability::I2cScl,
                    ],
                )
            });
            if is_i2c {
                continue;
            }
            // A pull-up anywhere on the net satisfies the requirement.
            let has_pullup = net.endpoints.iter().any(|e| {
                board
                    .component(e.component)
                    .and_then(|c| c.part.as_ref())
                    .is_some_and(|p| p.kind.eq_ignore_ascii_case("resistor"))
                    && other_pin_net(board, board.component(e.component).expect("checked"), e.pin)
                        .is_some_and(|other| is_rail_net(&domains, other))
            });
            if has_pullup {
                continue;
            }
            let (component, pin) = open_drains[0];
            out.push(
                DiagnosticBuilder::new(self.code(), self.severity, "open-drain net has no pull-up")
                    .location(Location::from_span(
                        file.to_string(),
                        net.endpoints
                            .first()
                            .map_or(synth_diagnostics::Span::new(0, 0), |e| e.source_span),
                    ))
                    .expected(format!(
                        "net `{}` to have a pull-up resistor to its logic rail",
                        net.name
                    ))
                    .found(format!(
                        "{} is open-drain on net `{}` and no pull-up resistor is present",
                        component.describe_pin(&pin.name),
                        net.name
                    ))
                    .message(format!(
                        "an open-drain output cannot drive high; add a pull-up on `{}` sized for the \
                         bus capacitance and clock rate",
                        net.name
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-ESD-001 — unprotected external connector signals
// -----------------------------------------------------------------------------

/// Signals leaving the board through a connector need ESD protection, and
/// a connector-fed rail needs reverse-polarity protection. "External" is
/// decided from the connector kind plus the registry capabilities
/// (USB / bus pins), so an internal board-to-board header is not forced
/// to carry TVS diodes.
pub(crate) struct ConnectorProtectionRule {
    enabled: bool,
}

impl ConnectorProtectionRule {
    #[must_use]
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            enabled: config.require_connector_protection,
        }
    }
}

/// Capabilities that mark a *signal* pin as reachable from outside the
/// enclosure. `UsbVbus` is deliberately excluded — a connector-fed rail
/// is a reverse-polarity question, not an ESD one.
fn is_external_signal(caps: &[synth_registry::PinCapability]) -> bool {
    use synth_registry::PinCapability as C;
    caps.iter()
        .any(|c| matches!(c, C::UsbDp | C::UsbDn | C::UsbCc | C::UartTx | C::UartRx))
}

/// The two bus lines of an RS-485 transceiver.
const RS485_LINES: [synth_registry::PinCapability; 2] = [
    synth_registry::PinCapability::Rs485A,
    synth_registry::PinCapability::Rs485B,
];

/// True when some pin on `net` carries one of `caps`.
fn net_has_any_capability(
    board: &Board,
    net: NetId,
    caps: &[synth_registry::PinCapability],
) -> bool {
    board.net(net).is_some_and(|target| {
        target
            .endpoints
            .iter()
            .any(|ep| crate::endpoint_has_any_capability(board, ep.component, ep.pin, caps))
    })
}

/// A connector that plausibly brings *power* in from outside (USB, a DC
/// jack, a battery lead). Used to decide whether a connector-fed rail
/// should carry reverse-polarity protection; a plain debug header is
/// deliberately not treated as a DC input.
fn is_power_connector(part: &Part) -> bool {
    let hay = format!(
        "{} {} {}",
        part.id.as_str(),
        part.kind,
        part.description.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    let tagged = part.pins.iter().any(|p| {
        p.capabilities
            .contains(&synth_registry::PinCapability::UsbVbus)
    });
    tagged
        || [
            "usb", "vbus", "dc_jack", "barrel", "battery", "batt", "power_in", "vin",
        ]
        .iter()
        .any(|needle| hay.contains(needle))
}

impl ErcRule for ConnectorProtectionRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-ESD-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        if !self.enabled {
            return Vec::new();
        }
        let domains = domains(board);
        let mut out = Vec::new();
        let mut checked: BTreeSet<(ComponentId, NetId)> = BTreeSet::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let kind = part.kind.to_ascii_lowercase();
            if !matches!(kind.as_str(), "connector" | "jack" | "receptacle") {
                continue;
            }
            for (idx, pin) in part.pins.iter().enumerate() {
                let pid = PinId(idx as u32);
                let Some(net) = pin_net(board, component.id, pid) else {
                    continue;
                };
                if !checked.insert((component.id, net)) {
                    continue;
                }
                let Some(target) = board.net(net) else {
                    continue;
                };
                // A ground net needs no protection device.
                if is_ground_net(&domains, target) {
                    continue;
                }
                // A supply feed: an inferred rail, or a connector pin
                // whose own type says it brings power in (a USB VBUS net
                // is not an inferred rail until something declares it).
                let supplies = is_rail_net(&domains, net)
                    || pin.electrical_type == ElectricalType::PowerInput
                    || pin
                        .capabilities
                        .contains(&synth_registry::PinCapability::UsbVbus);
                if supplies {
                    if !is_power_connector(part) || net_has_protection(board, net) {
                        continue;
                    }
                    out.push(net_diag(
                        self.code(),
                        Severity::Warning,
                        board,
                        target,
                        file,
                        DiagText {
                            title: "connector-fed rail has no reverse-polarity protection",
                            message: format!(
                                "rail `{}` is fed straight from {}; a reversed supply will \
                                 destroy every part on it",
                                target.name,
                                component.describe()
                            ),
                            expected: "a series diode, ideal-diode, or load switch between the \
                                       connector and the rail"
                                .to_string(),
                            found: format!(
                                "{} pin `{}` feeds rail `{}` with no protection device",
                                component.describe(),
                                pin.name,
                                target.name
                            ),
                        },
                    ));
                    continue;
                }
                // An externally-reachable signal net: the registry must
                // have tagged the pin as an interface pin, so a generic
                // header pin does not drag in a TVS requirement. An RS-485
                // line is recognised by the transceiver pin on its net,
                // since the connector pin itself carries no tag.
                if !is_external_signal(&pin.capabilities)
                    && !net_has_any_capability(board, net, &RS485_LINES)
                {
                    continue;
                }
                if net_has_protection(board, net) {
                    continue;
                }
                out.push(net_diag(
                    self.code(),
                    Severity::Warning,
                    board,
                    target,
                    file,
                    DiagText {
                        title: "external connector signal has no ESD protection",
                        message: format!(
                            "net `{}` is reachable from {} and carries no TVS/ESD device",
                            target.name,
                            component.describe()
                        ),
                        expected: "an ESD/TVS array between the connector pin and ground"
                            .to_string(),
                        found: format!(
                            "{} pin `{}` reaches net `{}` with no protection device",
                            component.describe(),
                            pin.name,
                            target.name
                        ),
                    },
                ));
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-RS485-001 — termination hard-wired across the bus
// -----------------------------------------------------------------------------

/// A terminator belongs only at the two ends of an RS-485 bus. One wired
/// straight across A and B loads a bus the board may sit in the middle of,
/// so it needs a jumper or switch in series.
pub(crate) struct Rs485TerminationRule;

impl ErcRule for Rs485TerminationRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-RS485-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::PinCapability as C;
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if !part.kind.eq_ignore_ascii_case("resistor") || part.pins.len() != 2 {
                continue;
            }
            let (Some(first), Some(second)) = (
                pin_net(board, component.id, PinId(0)),
                pin_net(board, component.id, PinId(1)),
            ) else {
                continue;
            };
            let a_to_b = |a: NetId, b: NetId| {
                net_has_any_capability(board, a, &[C::Rs485A])
                    && net_has_any_capability(board, b, &[C::Rs485B])
            };
            let a_net = if a_to_b(first, second) {
                first
            } else if a_to_b(second, first) {
                second
            } else {
                continue;
            };
            let Some(target) = board.net(a_net) else {
                continue;
            };
            out.push(net_diag(
                self.code(),
                Severity::Warning,
                board,
                target,
                file,
                DiagText {
                    title: "RS-485 termination is always connected",
                    message: format!(
                        "{} sits straight across the RS-485 A and B lines; away from the ends \
                         of a bus it loads the line",
                        component.describe()
                    ),
                    expected: "a jumper or switch in series with the terminator".to_string(),
                    found: format!("{} connects RS-485 A and B directly", component.describe()),
                },
            ));
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-LED-001 — LED current and the series resistor
// -----------------------------------------------------------------------------

/// Checks each LED's series resistor: that one exists, and that the
/// resulting current and resistor dissipation are sane. `Vf` comes from
/// the part description/id (the registry carries it textually) and the
/// rail voltage from the power domain map; with either unknown the rule
/// declines to fire.
pub(crate) struct LedCurrentRule {
    max_current_ma: f64,
}

impl LedCurrentRule {
    #[must_use]
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            max_current_ma: config.led_max_current_ma,
        }
    }
}

/// All decimal numbers in `text`, in order. Deliberately tiny: LED
/// descriptions are short and a full float parser is not needed.
fn numbers_in(text: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() || c == '.' {
            cur.push(c);
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse() {
                out.push(v);
            }
            cur.clear();
        }
    }
    if !cur.is_empty()
        && let Ok(v) = cur.parse()
    {
        out.push(v);
    }
    out
}

/// A plausible forward voltage: numbers outside 0.5–10 V are package
/// sizes and model numbers (`0603`, `1117`), not a Vf.
fn plausible_vf(v: f64) -> bool {
    (0.5..10.0).contains(&v)
}

/// Forward voltage implied by an LED part, in volts. A number stated
/// next to `Vf` wins; otherwise the colour family decides. `None` when
/// neither is available, so the rule declines to check that part.
fn forward_voltage_v(part: &Part) -> Option<f64> {
    let hay = format!(
        "{} {}",
        part.id.as_str(),
        part.description.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    // A stated Vf: the nearest plausible number to the `vf` token,
    // preferring the one before it ("~2.0V Vf").
    if let Some(idx) = hay.find("vf") {
        if let Some(v) = numbers_in(&hay[..idx])
            .into_iter()
            .rev()
            .find(|v| plausible_vf(*v))
        {
            return Some(v);
        }
        if let Some(v) = numbers_in(&hay[idx + 2..])
            .into_iter()
            .find(|v| plausible_vf(*v))
        {
            return Some(v);
        }
    }
    if hay.contains("infrared") || hay.contains("ir_led") {
        return Some(1.2);
    }
    if hay.contains("red") {
        return Some(1.9);
    }
    if hay.contains("yellow") || hay.contains("amber") {
        return Some(2.1);
    }
    if hay.contains("green") {
        return Some(2.2);
    }
    if hay.contains("blue") || hay.contains("white") {
        return Some(3.2);
    }
    None
}

/// The LED's series resistor: a resistor on either LED leg, with the
/// voltage the other leg is fed from. The feed is either a rail or the
/// supply of whatever drives the leg (a GPIO-driven LED is fed from its
/// MCU's rail). `None` when there is no resistor, or when the feed
/// voltage cannot be resolved.
fn led_series_resistor(
    board: &Board,
    domains: &Domains,
    part: &Part,
    led: ComponentId,
) -> Option<(Option<f64>, f64, String)> {
    for (i, _) in part.pins.iter().enumerate() {
        let Some(net) = pin_net(board, led, PinId(i as u32)) else {
            continue;
        };
        let Some(target) = board.net(net) else {
            continue;
        };
        for ep in &target.endpoints {
            let Some(resistor) = board.component(ep.component) else {
                continue;
            };
            let Some(rpart) = resistor.part.as_ref() else {
                continue;
            };
            if !rpart.kind.eq_ignore_ascii_case("resistor") {
                continue;
            }
            let Some(r) = resistor
                .value
                .as_deref()
                .and_then(crate::value::parse_resistance)
            else {
                continue;
            };
            if r <= 0.0 {
                continue;
            }
            let Some(far) = other_pin_net(board, resistor, ep.pin) else {
                continue;
            };
            // The feed: a rail directly, or the supply of the driver.
            let feed_v = net_voltage(domains, far).or_else(|| {
                board.net(far).and_then(|far_net| {
                    far_net.endpoints.iter().find_map(|e| {
                        board
                            .component(e.component)
                            .and_then(|c| component_supply_v(board, domains, c))
                    })
                })
            });
            return Some((feed_v, r, resistor.refdes.clone()));
        }
    }
    None
}

/// True when the LED has *no* series resistor on either leg.
fn led_has_no_series_resistor(board: &Board, part: &Part, led: ComponentId) -> bool {
    for (i, _) in part.pins.iter().enumerate() {
        let Some(net) = pin_net(board, led, PinId(i as u32)) else {
            continue;
        };
        if board.net(net).is_some_and(|target| {
            target.endpoints.iter().any(|e| {
                board
                    .component(e.component)
                    .and_then(|c| c.part.as_ref())
                    .is_some_and(|p| p.kind.eq_ignore_ascii_case("resistor"))
            })
        }) {
            return false;
        }
    }
    true
}

impl ErcRule for LedCurrentRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-LED-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for led in &board.components {
            let Some(part) = led.part.as_ref() else {
                continue;
            };
            if !part.kind.eq_ignore_ascii_case("led") {
                continue;
            }
            let Some(vf) = forward_voltage_v(part) else {
                continue;
            };
            if led_has_no_series_resistor(board, part, led.id) {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "LED without a series resistor",
                    )
                    .location(Location::from_span(file.to_string(), led.source_span))
                    .expected(format!(
                        "{} to connect in series with a current-limiting resistor",
                        led.describe()
                    ))
                    .found("no series resistor found on either LED leg".to_string())
                    .message(format!(
                        "{} has no series resistor; an LED driven without one will either not \
                         light or burn out",
                        led.describe()
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
                continue;
            }
            let Some((feed_v, r_ohms, resistor_refdes)) =
                led_series_resistor(board, &domains, part, led.id)
            else {
                continue;
            };
            // Without a resolvable feed voltage the current cannot be
            // judged — an unterminated value is not evidence of a fault.
            let Some(feed_v) = feed_v else {
                continue;
            };
            let i_ma = (feed_v - vf) / r_ohms * 1000.0;
            if i_ma <= 0.0 {
                continue;
            }
            out.extend(self.judge_current(&LedReading {
                led,
                file,
                feed_v,
                vf,
                r_ohms,
                resistor_refdes: &resistor_refdes,
                i_ma,
            }));
        }
        out
    }
}

/// One LED's measured operating point, for [`LedCurrentRule::judge_current`].
#[derive(Clone, Copy)]
struct LedReading<'a> {
    led: &'a synth_ir::Component,
    file: &'a str,
    feed_v: f64,
    vf: f64,
    r_ohms: f64,
    resistor_refdes: &'a str,
    i_ma: f64,
}

impl LedCurrentRule {
    /// The over-current (error) and over-dissipation (warning) findings
    /// for one LED, if either applies.
    fn judge_current(&self, reading: &LedReading<'_>) -> Vec<Diagnostic> {
        let LedReading {
            led,
            file,
            feed_v,
            vf,
            r_ohms,
            resistor_refdes,
            i_ma,
        } = *reading;
        let mut out = Vec::new();
        if i_ma > self.max_current_ma + 1e-6 {
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "LED current above the part's maximum",
                )
                .location(Location::from_span(file.to_string(), led.source_span))
                .expected(format!(
                    "{resistor_refdes} to limit {} to at most {:.0}mA",
                    led.describe(),
                    self.max_current_ma
                ))
                .found(format!(
                    "{i_ma:.1}mA through {} via {resistor_refdes}: ({feed_v:.1}V − {vf:.1}V Vf) / {}",
                    led.describe(),
                    format_resistance(r_ohms)
                ))
                .message(format!(
                    "raise the series resistor so the current stays under {:.0}mA, or the LED will                      be over-driven",
                    self.max_current_ma
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .smt_constraint(format!("(assert (<= led_current_ma {i_ma:.1}))"))
                .build(),
            );
            return out;
        }
        // Resistor dissipation: P = I²R. 0603 is good for ~0.1W.
        let p_w = (i_ma / 1000.0).powi(2) * r_ohms;
        if p_w > 0.1 {
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "LED series resistor dissipation above 0.1W",
                )
                .location(Location::from_span(file.to_string(), led.source_span))
                .expected(format!("{resistor_refdes} to dissipate at most 0.1W (0603)"))
                .found(format!(
                    "{resistor_refdes} dissipates {p_w:.3}W at {i_ma:.1}mA"
                ))
                .message(
                    "use a larger package or a higher resistance; a 0603 resistor is rated around                      0.1W"
                        .to_string(),
                )
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

fn format_resistance(ohms: f64) -> String {
    if ohms >= 1_000_000.0 {
        format!("{:.1}MΩ", ohms / 1_000_000.0)
    } else if ohms >= 1000.0 {
        format!("{:.1}kΩ", ohms / 1000.0)
    } else {
        format!("{ohms:.0}Ω")
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-007 — net names differing only by case
// -----------------------------------------------------------------------------

/// Two distinct nets whose names differ only by case. KiCad's net
/// resolution and most fab netlists fold case, so `SDA` and `Sda` can
/// silently merge (or, worse, one is simply lost) downstream.
pub(crate) struct CaseOnlyNetCollisionRule;

impl ErcRule for CaseOnlyNetCollisionRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-007"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut seen: BTreeMap<String, (&str, NetId)> = BTreeMap::new();
        for net in &board.nets {
            // Auto-generated names can't collide meaningfully.
            if net.auto_named {
                continue;
            }
            let key = net.name.to_ascii_lowercase();
            match seen.get(&key) {
                Some((first_name, first_id)) => out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "net names differ only by case",
                    )
                    .location(Location::from_span(
                        file.to_string(),
                        net.endpoints
                            .first()
                            .map_or(synth_diagnostics::Span::new(0, 0), |e| e.source_span),
                    ))
                    .expected(format!(
                        "net `{first_name}` and `{}` to use distinct spellings",
                        net.name
                    ))
                    .found(format!(
                        "nets `{first_name}` (id {}) and `{}` (id {}) collide case-insensitively",
                        first_id.0, net.name, net.id.0
                    ))
                    .message(format!(
                        "`{first_name}` and `{}` are different nets that many tools treat as the \
                         same name; rename one so the distinction survives",
                        net.name
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                ),
                None => {
                    seen.insert(key, (net.name.as_str(), net.id));
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-008 — declared label used only once
// -----------------------------------------------------------------------------

/// A user-declared net name that ends up on fewer than two endpoints: the
/// label joins nothing. `E-SYNTH-CONNECT-002` reports single-endpoint
/// nets in general; this rule owns the *declared-name* case so exactly
/// one rule fires for it (see `SingleEndpointNetRule`, which skips
/// declared names).
pub(crate) struct SingleUseLabelRule;

impl ErcRule for SingleUseLabelRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-008"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            if net.auto_named || net.endpoints.len() >= 2 {
                continue;
            }
            let uses = net.endpoints.len();
            let span = net
                .endpoints
                .first()
                .map_or(synth_diagnostics::Span::new(0, 0), |e| e.source_span);
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "declared net label used only once",
                )
                .location(Location::from_span(file.to_string(), span))
                .expected(format!(
                    "net `{}` to be referenced by at least two endpoints",
                    net.name
                ))
                .found(format!(
                    "declared net `{}` is used by {uses} endpoint(s)",
                    net.name
                ))
                .message(format!(
                    "the label `{}` connects nothing; either wire a second endpoint to it or drop \
                     the declaration",
                    net.name
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-009 — ground pin not on a ground net
// -----------------------------------------------------------------------------

/// A pin the part declares as a ground reference (or that is named
/// `gnd`/`vss`) sitting on a net that is not a ground: the classic
/// mis-wired ground, or a ground net that got renamed into a signal.
pub(crate) struct GroundPinOffGroundNetRule;

fn looks_like_ground_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "gnd" | "vss" | "vssa" | "gnda" | "agnd" | "dgnd" | "ground" | "0v" | "vee"
    ) || lower.starts_with("gnd")
        || lower.starts_with("vss")
}

impl ErcRule for GroundPinOffGroundNetRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-009"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for net in &board.nets {
            if is_ground_net(&domains, net) {
                continue;
            }
            // A net that only *looks* unclassified is not evidence of a
            // mis-wire: an auto-named net joining a `gnd` pin to a
            // bypass cap is an ordinary ground. Only fire when the net
            // is positively something else — an inferred rail, a
            // declared non-ground name, or a net carrying a supply
            // output.
            let gnd_named_pins = net
                .endpoints
                .iter()
                .filter(|e| {
                    board
                        .pin(e.component, e.pin)
                        .is_some_and(|p| looks_like_ground_name(&p.name))
                })
                .count();
            let declared_name = !net.auto_named;
            let positively_non_ground = is_rail_net(&domains, net.id)
                || crate::net_has_power_output(board, net)
                || declared_name;
            if gnd_named_pins >= 2 || !positively_non_ground {
                continue;
            }
            for ep in &net.endpoints {
                let Some(component) = board.component(ep.component) else {
                    continue;
                };
                let Some(pin) = board.pin(ep.component, ep.pin) else {
                    continue;
                };
                let declared_ground = pin.electrical_type == ElectricalType::GroundReference
                    || looks_like_ground_name(&pin.name);
                if !declared_ground {
                    continue;
                }
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "ground pin on a non-ground net",
                    )
                    .location(Location::from_span(file.to_string(), ep.source_span))
                    .expected("the pin to sit on a ground net (`GND`, `VSS`, …)".to_string())
                    .found(format!(
                        "{} is a ground pin on net `{}`",
                        component.describe_pin(&pin.name),
                        net.name
                    ))
                    .message(format!(
                        "{} is tied to `{}`, which is not a ground net; check for a mis-wire or a \
                         ground net that was renamed",
                        component.describe_pin(&pin.name),
                        net.name
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-010 — units of one part on different rails
// -----------------------------------------------------------------------------

/// A multi-unit part (a dual op-amp, a quad gate, …) whose units are
/// powered from different positive rails. Each unit is elsewhere in the
/// schematic, so the mistake is invisible locally; the regulator/tie
/// must be consistent across the whole package.
pub(crate) struct MultiUnitRailSplitRule;

impl ErcRule for MultiUnitRailSplitRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-010"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            // Group positive power pins by their unit tag.
            let mut by_unit: BTreeMap<String, BTreeSet<NetId>> = BTreeMap::new();
            for (idx, pin) in part.pins.iter().enumerate() {
                if pin.electrical_type != ElectricalType::PowerInput
                    || looks_like_ground_name(&pin.name)
                {
                    continue;
                }
                let unit = pin.unit.clone().unwrap_or_else(|| "1".to_string());
                if let Some(net) = pin_net(board, component.id, PinId(idx as u32)) {
                    by_unit.entry(unit).or_default().insert(net);
                }
            }
            if by_unit.len() < 2 {
                continue;
            }
            // Collect each unit's rail voltage(s).
            let mut unit_rails: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for (unit, nets) in &by_unit {
                for net in nets {
                    let label = board
                        .net(*net)
                        .map_or_else(|| format!("net_{}", net.0), |n| n.name.clone());
                    unit_rails.entry(unit.clone()).or_default().insert(label);
                }
            }
            let distinct: BTreeSet<&String> = unit_rails.values().flat_map(|s| s.iter()).collect();
            if distinct.len() < 2 {
                continue;
            }
            let _ = &domains;
            let detail: Vec<String> = unit_rails
                .iter()
                .map(|(unit, rails)| {
                    format!(
                        "unit {unit} → {}",
                        rails.iter().cloned().collect::<Vec<_>>().join(", ")
                    )
                })
                .collect();
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "units of one part powered from different rails",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(format!(
                    "every unit of {} to share one positive supply rail",
                    component.describe()
                ))
                .found(detail.join("; "))
                .message(format!(
                    "{} is a multi-unit package whose units are tied to different positive rails; \
                     a package has one supply, so this is either a mis-wire or the wrong symbol",
                    component.describe()
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-UNIT-002 — registry unit tags disagree with the symbol's units
// -----------------------------------------------------------------------------

/// A part whose registry `unit` tags promise more units than its KiCad
/// symbol declares, or a multi-unit-tagged part with no stock symbol
/// mapping at all.
///
/// The exporter stacks one placed symbol per unit from the *symbol's*
/// unit inventory (`symbol_<unit>_<style>` sub-symbols); the registry
/// tags are only grouping metadata for `E-SYNTH-NAME-010`. When the two
/// disagree the schematic and the rail-split check reason about
/// different packages, so the mismatch is an error. A tagged part with
/// no `kicad_symbol` mapping (a synthesized rectangle) exports as a
/// single unit today — that limitation is a warning, not a block.
///
/// Declines (never guesses) when the symbol library is unavailable:
/// `symbol_units` returns `None` both for a missing mapping and for an
/// uninstallable library, and only the former is actionable here.
pub(crate) struct UnitTagMismatchRule;

impl ErcRule for UnitTagMismatchRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-UNIT-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let tags: BTreeSet<&str> = part
                .pins
                .iter()
                .filter_map(|p| p.unit.as_deref())
                .filter(|u| !u.is_empty())
                .collect();
            if tags.len() < 2 {
                continue;
            }
            match part
                .kicad_symbol
                .as_deref()
                .and_then(synth_layout::kicad_lib_loader::symbol_units)
            {
                Some((_, count)) => {
                    if (tags.len() as u32) > count {
                        let tag_list = tags.iter().copied().collect::<Vec<_>>().join(", ");
                        out.push(
                            DiagnosticBuilder::new(
                                self.code(),
                                Severity::Error,
                                "registry unit tags exceed the symbol's units",
                            )
                            .location(Location::from_span(
                                file.to_string(),
                                component.source_span,
                            ))
                            .expected(format!(
                                "at most {count} unit tags on {} (the symbol declares {count} units)",
                                component.describe()
                            ))
                            .found(format!(
                                "{} declares {} units ({tag_list})",
                                component.describe(),
                                tags.len()
                            ))
                            .message(format!(
                                "{} tags pins with {} distinct units ({tag_list}) but its symbol \
                                 declares only {count}; fix the registry unit tags or point the \
                                 part at the correct multi-unit symbol",
                                component.describe(),
                                tags.len()
                            ))
                            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                            .build(),
                        );
                    }
                }
                None => {
                    // No mapping at all: the exporter draws one unit, so
                    // per-unit ERC grouping has no schematic counterpart.
                    if part.kicad_symbol.is_none() {
                        let tag_list = tags.iter().copied().collect::<Vec<_>>().join(", ");
                        out.push(
                            DiagnosticBuilder::new(
                                self.code(),
                                Severity::Warning,
                                "multi-unit tags without a multi-unit symbol",
                            )
                            .location(Location::from_span(
                                file.to_string(),
                                component.source_span,
                            ))
                            .expected(format!(
                                "{} to map to a multi-unit KiCad symbol",
                                component.describe()
                            ))
                            .found(format!(
                                "{} declares {} units ({tag_list}) but has no stock symbol mapping, \
                                 so it exports as a single unit",
                                component.describe(),
                                tags.len()
                            ))
                            .message(format!(
                                "give {} a multi-unit `kicad_symbol` or drop the unit tags; until \
                                 then every pin shares one schematic body",
                                component.describe()
                            ))
                            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                            .build(),
                        );
                    }
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PINMUX-002 — a named function routed to a pin that cannot carry it
// -----------------------------------------------------------------------------

/// A net whose *name* names a function (`I2C1_SCL`, `UART0_TX`,
/// `USB_DP`) must only reach pins that declare that function. The
/// capability-consistency rules (`E-SYNTH-I2C-001`, `-SPI-001`,
/// `-UART-001`, `-USB-001`) already cover a net that carries a
/// *dedicated* peripheral pin; this rule covers the remaining case — a
/// net named for a function whose endpoints are all muxable pins, so no
/// dedicated peer exists to demand the protocol. A pin that declares no
/// capabilities at all (a resistor, a capacitor) is never judged: it
/// legitimately sits on the net.
pub(crate) struct PinFunctionSupportRule;

impl ErcRule for PinFunctionSupportRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PINMUX-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            let Some(func) = PinCapability::from_net_name(&net.name) else {
                continue;
            };
            // If a dedicated peripheral pin for this family is present,
            // the protocol-consistency rule already owns the net.
            if net
                .endpoints
                .iter()
                .any(|e| is_dedicated_for(board, e.component, e.pin, func))
            {
                continue;
            }
            for endpoint in &net.endpoints {
                let Some(pin) = board.pin(endpoint.component, endpoint.pin) else {
                    continue;
                };
                if pin.capabilities.is_empty() || pin.capabilities.contains(&func) {
                    continue;
                }
                let Some(component) = board.component(endpoint.component) else {
                    continue;
                };
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "function routed to a pin that does not support it",
                    )
                    .location(Location::from_span(file.to_string(), endpoint.source_span))
                    .expected(format!(
                        "every pin on net `{}` to declare `{}`",
                        net.name,
                        crate::cap_name(func)
                    ))
                    .found(format!(
                        "{} has no `{}` capability",
                        component.describe_pin(&pin.name),
                        crate::cap_name(func)
                    ))
                    .message(format!(
                        "net `{}` names the `{}` function, but {} cannot carry it; move the net to \
                         a pin that lists `{}`, or rename the net if it is not that function",
                        net.name,
                        crate::cap_name(func),
                        component.describe_pin(&pin.name),
                        crate::cap_name(func),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

/// True when the pin is a *dedicated* peer for `func`'s protocol family:
/// it declares a capability from that family and none from a competing
/// family. Muxable MCU pins (many families at once) are not dedicated.
fn is_dedicated_for(board: &Board, c: ComponentId, p: PinId, func: PinCapability) -> bool {
    let Some((family, competing)) = protocol_family(func) else {
        return false;
    };
    endpoint_has_any_capability(board, c, p, family)
        && !endpoint_has_any_capability(board, c, p, competing)
}

/// The capability family `func` belongs to, paired with the families it
/// competes with on a muxable pin. `None` for a capability that is not
/// a muxed protocol function, so the mux rules never judge it.
#[allow(clippy::too_many_lines)]
fn protocol_family(
    func: PinCapability,
) -> Option<(&'static [PinCapability], &'static [PinCapability])> {
    use PinCapability::{
        Gpio, I2cScl, I2cSda, SpiCs, SpiMiso, SpiMosi, SpiSck, UartRx, UartTx, UsbCc, UsbDn, UsbDp,
        UsbVbus,
    };
    const I2C: &[PinCapability] = &[I2cSda, I2cScl];
    const SPI: &[PinCapability] = &[SpiMosi, SpiMiso, SpiSck, SpiCs];
    const UART: &[PinCapability] = &[UartTx, UartRx];
    const USB: &[PinCapability] = &[UsbDp, UsbDn, UsbVbus, UsbCc];
    const I2C_RIVALS: &[PinCapability] = &[
        Gpio, SpiMosi, SpiMiso, SpiSck, SpiCs, UartTx, UartRx, UsbDp, UsbDn, UsbVbus, UsbCc,
    ];
    const SPI_RIVALS: &[PinCapability] = &[
        Gpio, I2cSda, I2cScl, UartTx, UartRx, UsbDp, UsbDn, UsbVbus, UsbCc,
    ];
    const UART_RIVALS: &[PinCapability] = &[
        Gpio, I2cSda, I2cScl, SpiMosi, SpiMiso, SpiSck, SpiCs, UsbDp, UsbDn, UsbVbus, UsbCc,
    ];
    const USB_RIVALS: &[PinCapability] = &[
        Gpio, I2cSda, I2cScl, SpiMosi, SpiMiso, SpiSck, SpiCs, UartTx, UartRx,
    ];
    match func {
        I2cSda | I2cScl => Some((I2C, I2C_RIVALS)),
        SpiMosi | SpiMiso | SpiSck | SpiCs => Some((SPI, SPI_RIVALS)),
        UartTx | UartRx => Some((UART, UART_RIVALS)),
        UsbDp | UsbDn | UsbVbus | UsbCc => Some((USB, USB_RIVALS)),
        _ => None,
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CAP-001 — Class-II ceramic at a high DC bias
// -----------------------------------------------------------------------------

/// A Class-II ceramic capacitor (X5R/X7R/X7S/Y5V/Z5U) sitting on a rail
/// at a large fraction of its rated voltage. Class-II dielectrics lose
/// effective capacitance under DC bias — an X7R "10 µF" at 80 % of its
/// rating can deliver a small fraction of nominal — so a design that
/// trusts the nominal value is under-decoupled. The rule needs the
/// dielectric and voltage rating (Phase 7 structured values) *and* a
/// known rail voltage; if any is missing it declines rather than
/// guessing.
pub(crate) struct CeramicDcBiasDeratingRule {
    threshold: f64,
}

impl CeramicDcBiasDeratingRule {
    pub(crate) fn new(config: &ErcConfig) -> Self {
        Self {
            threshold: config.ceramic_dc_bias_threshold,
        }
    }
}

impl ErcRule for CeramicDcBiasDeratingRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CAP-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let domains = domains(board);
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if part.kind != "capacitor" {
                continue;
            }
            let Some(dielectric) = component.properties.get("Dielectric") else {
                continue;
            };
            if !is_class_two_ceramic(dielectric) {
                continue;
            }
            let Some(rated_v) = component
                .properties
                .get("Voltage")
                .and_then(|v| crate::parse_voltage(v))
            else {
                continue;
            };
            if rated_v <= 0.0 {
                continue;
            }
            // The highest rail voltage the capacitor bridges.
            let mut bias: Option<(f64, &str)> = None;
            for idx in 0..part.pins.len() {
                for (net_id, net) in board.nets_containing(component.id, PinId(idx as u32)) {
                    let Some(v) = net_voltage(&domains, net_id) else {
                        continue;
                    };
                    if v > bias.map_or(f64::NEG_INFINITY, |(bv, _)| bv) {
                        bias = Some((v, net.name.as_str()));
                    }
                }
            }
            let Some((bias_v, rail)) = bias else {
                continue;
            };
            if bias_v <= 0.0 {
                continue;
            }
            let ratio = bias_v / rated_v;
            if ratio <= self.threshold {
                continue;
            }
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "Class-II ceramic used at a high DC bias",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(format!(
                    "a Class-II ceramic to run at or below {:.0}% of its rated voltage, or a \
                     higher-rated / Class-I (C0G/NP0) part",
                    self.threshold * 100.0
                ))
                .found(format!(
                    "{} ({dielectric}, {rated_v:.0} V) sits on `{rail}` at {bias_v:.1} V ({:.0}% of rating)",
                    component.describe(),
                    ratio * 100.0
                ))
                .message(format!(
                    "{} is a Class-II ceramic at {:.0}% of its rated voltage; DC bias can cut its \
                     effective capacitance well below nominal — derate it in the design or use a \
                     higher-voltage / C0G part",
                    component.describe(),
                    ratio * 100.0
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

/// Class-II and Class-III ceramic dielectrics: the ones whose effective
/// capacitance falls under DC bias. Class-I (C0G/NP0) is stable and
/// never flagged.
fn is_class_two_ceramic(dielectric: &str) -> bool {
    matches!(
        dielectric.trim().to_ascii_uppercase().as_str(),
        "X5R" | "X7R" | "X7S" | "X7T" | "X6S" | "Y5V" | "Z5U"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_voltage_reads_the_description() {
        let mut part = Part {
            id: synth_registry::PartId("led_red_0603".into()),
            kind: "led".into(),
            description: Some("Red LED, 0603 package, ~2.0V Vf".into()),
            ..default_part()
        };
        // "2.0V Vf" is stated, so it wins over the colour table.
        assert_eq!(forward_voltage_v(&part), Some(2.0));
        part.description = None;
        assert_eq!(forward_voltage_v(&part), Some(1.9), "red fallback");
        part.id = synth_registry::PartId("led_blue_0603".into());
        assert_eq!(forward_voltage_v(&part), Some(3.2));
    }

    #[test]
    fn resistance_formatting() {
        assert_eq!(format_resistance(330.0), "330Ω");
        assert_eq!(format_resistance(4700.0), "4.7kΩ");
        assert_eq!(format_resistance(1_000_000.0), "1.0MΩ");
    }

    fn default_part() -> Part {
        Part {
            id: synth_registry::PartId("x".into()),
            kind: "led".into(),
            description: None,
            version: 0,
            lifecycle: synth_registry::Lifecycle::Active,
            signed_by: Vec::new(),
            substitutes: Vec::new(),
            mpn: None,
            lcsc_pn: None,
            pins: Vec::new(),
            required_decoupling: Vec::new(),
            kicad_symbol: None,
            kicad_footprint: None,
            footprint_dimensions: None,
            operating_conditions: None,
            provenance: None,
            spice: None,
        }
    }
}
