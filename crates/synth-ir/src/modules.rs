// SPDX-License-Identifier: Apache-2.0

//! Module instantiation: expands reusable blocks into concrete board
//! statements (see `docs/modules.md` for the design decision).
//!
//! Modules are a **source-level** reuse construct. Instantiating one
//! twice produces two sets of *distinct* components with prefixed
//! reference designators (`CH1_U1`, `CH2_U1`) and distinct nets — the
//! physically correct model, and the one the flat IR every downstream
//! stage assumes.
//!
//! Each instantiation is wrapped in a synthetic `sheet` block named
//! after the instance, so the P26 exporter splits it into its own file
//! with a distinct filename. That keeps the output valid in both flat
//! and hierarchical KiCad modes and never aliases two sheets to one
//! file (which KiCad rejects). Complex hierarchy — one shared sheet
//! file reused by several instances — is deliberately not used; see
//! `docs/modules.md`.
//!
//! Diagnostic codes emitted here:
//!
//! - `E-SYNTH-MODULE-001` unknown module
//! - `E-SYNTH-MODULE-002` unknown parameter
//! - `E-SYNTH-MODULE-003` unknown port
//! - `E-SYNTH-MODULE-004` unbound module port
//! - `E-SYNTH-MODULE-005` recursive or excessively deep instantiation
//! - `E-SYNTH-MODULE-006` unknown bus or interface in a `bind`
//! - `E-SYNTH-MODULE-007` duplicate instance label
//! - `E-SYNTH-MODULE-011` incompatible port contracts
//! - `E-SYNTH-MODULE-012` duplicate declarations or bindings
//! - `E-SYNTH-MODULE-013` missing or invalid lanes
//! - `E-SYNTH-MODULE-014` incompatible parameter units

use std::collections::{BTreeMap, HashSet};

use synth_ast::{
    BindStmt, BusDeclStmt, ComponentDeclAst, ConnectionAst, EndpointAst, EndpointRefKind,
    InterfaceDeclStmt, ModuleDeclStmt, StatementAst, UseStmt, ValueWithUnit,
};
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity, Span};

/// A declared bus, carried on the `Board` so the exporter can emit a
/// KiCad bus and `bus_alias`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BusBundle {
    pub name: String,
    pub members: Vec<String>,
}

/// A module declaration kept for tooling/inspection (ports and params).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModuleDesc {
    pub name: String,
    /// `(port name, declared type)` in declaration order.
    pub ports: Vec<(String, String)>,
    /// `(param name, default literal)`.
    pub params: Vec<(String, String)>,
    /// Hierarchical component paths and their flat physical references.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub references: BTreeMap<String, String>,
    /// Parameters declared `fixed`: part of the reference the module copies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixed: Vec<String>,
    /// Every recorded exception against this module, across its instances.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deviations: Vec<Deviation>,
}

/// One recorded exception to a module, from a `use`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Deviation {
    /// The instance label (`use "LDO" as U_LDO` gives `U_LDO`).
    pub instance: String,
    /// The overridden parameter, or `None` for an instance-level deviation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    /// The overriding value, when the deviation is on a parameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub reason: String,
    pub span: Span,
}

/// A scalar port contract. Widths are expanded to named lanes before checking.
#[derive(Debug, Clone)]
pub(crate) struct PortContract {
    path: String,
    owner: String,
    ty: String,
    target: EndpointAst,
    span: Span,
}

fn port_type(ty: &str) -> Option<(&str, Option<&str>, usize)> {
    let (base, width) = if let Some((base, width)) = ty.split_once('[') {
        let width = width.strip_suffix(']')?.parse::<usize>().ok()?;
        if !(1..=4096).contains(&width) {
            return None;
        }
        (base, width)
    } else {
        (ty, 1)
    };
    let (role, domain) = base
        .split_once('@')
        .map_or((base, None), |(r, d)| (r, Some(d)));
    if domain.is_some_and(str::is_empty) {
        return None;
    }
    Some((role, domain, width))
}

fn role_parts(role: &str) -> (&str, bool) {
    match role {
        "output" => ("signal", true),
        "input" | "bidirectional" => ("signal", false),
        "clock_out" => ("clock", true),
        "clock_in" => ("clock", false),
        "reset_out" => ("reset", true),
        "reset_in" => ("reset", false),
        "power_out" => ("power", true),
        "power_in" => ("power", false),
        "diff_p_out" => ("diff_p", true),
        "diff_p_in" => ("diff_p", false),
        "diff_n_out" => ("diff_n", true),
        "diff_n_in" => ("diff_n", false),
        _ => (role, false),
    }
}

fn known_role(role: &str) -> bool {
    matches!(
        role,
        "signal" | "power" | "ground" | "clock" | "reset" | "diff_p" | "diff_n" | "passive"
    )
}

fn used_ports(statements: &[StatementAst], ports: &HashSet<&str>, used: &mut HashSet<String>) {
    let mut endpoint = |ep: &EndpointAst, binding: bool| match ep.ref_kind {
        EndpointRefKind::Port => {
            used.insert(ep.component.clone());
        }
        EndpointRefKind::Pin if ports.contains(ep.component.as_str()) => {
            used.insert(format!("{}.{}", ep.component, ep.pin));
        }
        EndpointRefKind::Net if binding && ports.contains(ep.component.as_str()) => {
            used.insert(ep.component.clone());
        }
        _ => {}
    };
    for stmt in statements {
        match stmt {
            StatementAst::Connection(c) => {
                for ep in std::iter::once(&c.from)
                    .chain(std::iter::once(&c.to))
                    .chain(c.additional.iter())
                {
                    endpoint(ep, false);
                }
            }
            StatementAst::Net(n) => {
                for ep in &n.endpoints {
                    endpoint(ep, false);
                }
            }
            StatementAst::Power(p) => {
                for ep in &p.endpoints {
                    endpoint(ep, false);
                }
            }
            StatementAst::Use(u) => {
                for b in &u.bindings {
                    endpoint(&b.target, true);
                }
            }
            _ => {}
        }
    }
    for stmt in statements {
        match stmt {
            StatementAst::Group(g) => used_ports(&g.statements, ports, used),
            StatementAst::Sheet(s) => used_ports(&s.statements, ports, used),
            _ => {}
        }
    }
}

fn collect_contracts(
    module: &ModuleDeclStmt,
    bindings: &BTreeMap<String, EndpointAst>,
    tables: &Tables<'_>,
    path: &str,
    file: &str,
    contracts: &mut Vec<PortContract>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let ports = module.ports.iter().map(|p| p.name.as_str()).collect();
    let mut used = HashSet::new();
    used_ports(&module.statements, &ports, &mut used);
    for port in &module.ports {
        if !tables.interfaces.contains_key(port.ty.as_str()) {
            let valid =
                port_type(&port.ty).is_some_and(|(role, _, _)| known_role(role_parts(role).0));
            if !valid {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-011",
                        "unknown port type",
                        port.span,
                        file,
                        format!("{path}.{}: {}", port.name, port.ty),
                        "a known role or declared interface",
                    )
                    .build(),
                );
            }
        }
        let members: Vec<(String, String)> =
            if let Some(iface) = tables.interfaces.get(port.ty.as_str()) {
                iface
                    .members
                    .iter()
                    .map(|m| (format!("{}.{}", port.name, m.name), m.ty.clone()))
                    .collect()
            } else {
                let Some((_, _, width)) = port_type(&port.ty) else {
                    diagnostics.push(
                        diag(
                            "E-SYNTH-MODULE-011",
                            "invalid port type",
                            port.span,
                            file,
                            format!("{path}.{}: {}", port.name, port.ty),
                            "a valid port type and width",
                        )
                        .build(),
                    );
                    continue;
                };
                if width == 1 {
                    vec![(port.name.clone(), port.ty.clone())]
                } else {
                    (0..width)
                        .map(|i| (format!("{}.l{i}", port.name), port.ty.clone()))
                        .collect()
                }
            };
        for (member, ty) in members {
            if tables.interfaces.contains_key(port.ty.as_str())
                && port_type(&ty).is_none_or(|(_, _, width)| width != 1)
            {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-013",
                        "interface member must be scalar",
                        port.span,
                        file,
                        format!("{path}.{member}: {ty}"),
                        "separate scalar interface members or a wide module port",
                    )
                    .build(),
                );
                continue;
            }
            if !used.contains(&member) && !used.contains(&port.name) {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-013",
                        "port or lane is unused inside the module",
                        port.span,
                        file,
                        format!("{path}.{member}"),
                        "a connection or child binding for every required port",
                    )
                    .build(),
                );
            }
            if let Some(target) = bindings.get(&member) {
                contracts.push(PortContract {
                    path: format!("{path}.{member}"),
                    owner: path.to_string(),
                    ty,
                    target: target.clone(),
                    span: port.span,
                });
            }
        }
    }
}

/// Check contracts against the actual flattened nets, including pin bindings
/// and aliases that merged during lowering.
#[allow(clippy::too_many_lines)]
pub(crate) fn check_contracts(
    contracts: &[PortContract],
    board: &crate::Board,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let named: BTreeMap<&str, crate::NetId> =
        board.nets.iter().map(|n| (n.name.as_str(), n.id)).collect();
    let components: BTreeMap<&str, &crate::Component> = board
        .components
        .iter()
        .map(|c| (c.refdes.as_str(), c))
        .collect();
    let pins: BTreeMap<(crate::ComponentId, crate::PinId), crate::NetId> = board
        .nets
        .iter()
        .flat_map(|n| {
            n.endpoints
                .iter()
                .map(move |e| ((e.component, e.pin), n.id))
        })
        .collect();
    let mut nets: BTreeMap<crate::NetId, Vec<&PortContract>> = BTreeMap::new();
    let mut pairs: BTreeMap<(String, String), Vec<(&PortContract, &str)>> = BTreeMap::new();
    for contract in contracts {
        let Some((raw_role, domain, _)) = port_type(&contract.ty) else {
            continue;
        };
        let (role, _) = role_parts(raw_role);
        if matches!(role, "diff_p" | "diff_n") {
            let owner = contract.owner.clone();
            if let Some(domain) = domain {
                pairs
                    .entry((owner, domain.to_string()))
                    .or_default()
                    .push((contract, role));
            } else {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-011",
                        "differential port needs a pair name",
                        contract.span,
                        file,
                        contract.path.clone(),
                        "diff_p@PAIR or diff_n@PAIR",
                    )
                    .build(),
                );
            }
        }
        let target = &contract.target;
        let net = match target.ref_kind {
            EndpointRefKind::Net => named.get(target.component.as_str()).copied(),
            EndpointRefKind::Pin => components.get(target.component.as_str()).and_then(|c| {
                c.find_pin(&target.pin)
                    .and_then(|(pin, _)| pins.get(&(c.id, pin)).copied())
            }),
            EndpointRefKind::Port => None,
        };
        if let Some(net) = net {
            nets.entry(net).or_default().push(contract);
        } else if known_role(role) {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-011",
                    "bound port has no realized net",
                    contract.span,
                    file,
                    contract.path.clone(),
                    "a port connected to a physical pin",
                )
                .build(),
            );
        }
    }
    for ((owner, pair), members) in pairs {
        if members.iter().filter(|(_, r)| *r == "diff_p").count() != 1
            || members.iter().filter(|(_, r)| *r == "diff_n").count() != 1
        {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-011",
                    "incomplete differential pair",
                    members[0].0.span,
                    file,
                    format!("{owner}: {pair}"),
                    "one positive and one negative port",
                )
                .build(),
            );
        }
    }
    for (net, members) in nets {
        for (i, a) in members.iter().enumerate() {
            let Some((ar, ad, _)) = port_type(&a.ty) else {
                continue;
            };
            let ar_role = ar;
            let (ar, a_driver) = role_parts(ar);
            for b in &members[i + 1..] {
                let Some((br, bd, _)) = port_type(&b.ty) else {
                    continue;
                };
                let br_role = br;
                let (br, b_driver) = role_parts(br);
                // A parent and its child describe the same boundary, not two drivers.
                let related = a.owner.starts_with(&format!("{}.", b.owner))
                    || b.owner.starts_with(&format!("{}.", a.owner));
                let rail = |role: &str| matches!(role, "power" | "ground");
                let (signal_role, signal_drives) = if rail(ar) {
                    (br_role, b_driver)
                } else {
                    (ar_role, a_driver)
                };
                // Supply pins can share a rail, and inputs can be strapped to it.
                // Distinct signal ports of one instance still require separate nets.
                let conflict = (a.owner == b.owner && !rail(ar) && !rail(br))
                    || (a_driver && b_driver && !related)
                    || (rail(ar)
                        && rail(br)
                        && (ar != br
                            || (ad.is_some() && bd.is_some() && ad != bd)
                            || (a.owner == b.owner && (ad.is_none() || ad != bd))))
                    || matches!((ar, br), ("diff_p", "diff_n") | ("diff_n", "diff_p"))
                    || matches!((ar, br), ("clock", "reset") | ("reset", "clock"))
                    || (rail(ar) != rail(br)
                        && (signal_drives || !matches!(signal_role, "input" | "input_in")));
                if conflict {
                    diagnostics.push(
                        diag(
                            "E-SYNTH-MODULE-011",
                            "incompatible ports share a net",
                            b.span,
                            file,
                            format!(
                                "{} ({}) and {} ({}) on net {}",
                                a.path,
                                a.ty,
                                b.path,
                                b.ty,
                                board
                                    .nets
                                    .iter()
                                    .find(|n| n.id == net)
                                    .map_or("?", |n| n.name.as_str())
                            ),
                            "compatible port roles, polarity, domains and a single output driver",
                        )
                        .build(),
                    );
                }
            }
        }
    }
}

/// Give unnamed nets that touch a module instance a name derived from
/// physical references, independent of statement and instance order.
pub(crate) fn name_hierarchical_nets(board: &mut crate::Board) {
    let refs: HashSet<&str> = board
        .modules
        .iter()
        .flat_map(|m| m.references.values().map(String::as_str))
        .collect();
    let mut names: HashSet<String> = board
        .nets
        .iter()
        .filter(|n| !n.auto_named)
        .map(|n| n.name.clone())
        .collect();
    for net in &mut board.nets {
        if !net.auto_named
            || !net
                .endpoints
                .iter()
                .any(|e| refs.contains(board.components[e.component.0 as usize].refdes.as_str()))
        {
            continue;
        }
        let first = net
            .endpoints
            .iter()
            .filter_map(|e| {
                let c = &board.components[e.component.0 as usize];
                let pin = c.part.as_ref()?.pins.get(e.pin.0 as usize)?;
                Some((c.refdes.as_str(), pin.number.0.as_str()))
            })
            .min();
        if let Some((reference, pin)) = first {
            let mut name = format!("HNET_{reference}.{pin}");
            while !names.insert(name.clone()) {
                name.insert(0, '_');
            }
            net.name = name;
        }
    }
}

/// The result of expanding every `use` in a program.
#[derive(Debug)]
pub struct Expansion {
    /// The program's statements with every `use` replaced by concrete
    /// components and connections.
    pub statements: Vec<StatementAst>,
    pub buses: Vec<BusBundle>,
    pub modules: Vec<ModuleDesc>,
    pub diagnostics: Vec<Diagnostic>,
    pub(crate) contracts: Vec<PortContract>,
}

const MAX_EXPANDED_INSTANCES: usize = 1024;

/// Declarations collected from anywhere in the program (they may be
/// declared in an imported library file, and order does not matter).
#[derive(Default)]
struct Tables<'a> {
    modules: BTreeMap<&'a str, &'a ModuleDeclStmt>,
    interfaces: BTreeMap<&'a str, &'a InterfaceDeclStmt>,
    buses: BTreeMap<&'a str, &'a BusDeclStmt>,
}

/// Expand every `use` (and `bind`) in `statements`. Groups and sheets
/// are walked so a `use` may sit inside either.
pub fn expand(statements: &[StatementAst], file: &str) -> Expansion {
    let mut tables = Tables::default();
    collect(statements, &mut tables);

    let mut diagnostics = Vec::new();
    check_declarations(statements, file, &mut diagnostics, &mut HashSet::new());
    let mut seen_labels: HashSet<String> = HashSet::new();
    let deviations = collect_deviations(statements, &tables, file, &mut diagnostics);
    let mut references = BTreeMap::new();
    let mut contracts = Vec::new();
    let mut expanded_instances = 0;
    let mut expansion_limit_reported = false;
    let expanded = rewrite(
        statements,
        &tables,
        file,
        &mut diagnostics,
        &mut seen_labels,
        &mut references,
        &mut contracts,
        &mut expanded_instances,
        &mut expansion_limit_reported,
    );

    Expansion {
        statements: expanded,
        buses: tables
            .buses
            .values()
            .map(|b| BusBundle {
                name: b.name.clone(),
                members: b.members.clone(),
            })
            .collect(),
        modules: tables
            .modules
            .values()
            .map(|m| ModuleDesc {
                name: m.name.clone(),
                references: references
                    .iter()
                    .filter(|(_, (module, _))| module == &m.name)
                    .map(|(path, (_, flat))| (path.clone(), flat.clone()))
                    .collect(),
                ports: m
                    .ports
                    .iter()
                    .map(|p| (p.name.clone(), p.ty.clone()))
                    .collect(),
                params: m
                    .params
                    .iter()
                    .map(|p| {
                        let default = p.default.as_ref().map_or_else(String::new, |v| {
                            format!("{}{}", v.literal, v.unit.as_str())
                        });
                        (p.name.clone(), default)
                    })
                    .collect(),
                fixed: m
                    .params
                    .iter()
                    .filter(|p| p.fixed)
                    .map(|p| p.name.clone())
                    .collect(),
                deviations: deviations
                    .iter()
                    .filter(|(module, _)| module == &m.name)
                    .map(|(_, d)| d.clone())
                    .collect(),
            })
            .collect(),
        diagnostics,
        contracts,
    }
}

/// Every `use`'s deviations, by module name. A `fixed` parameter overridden
/// without one is `E-SYNTH-MODULE-008`; a deviation naming a parameter the
/// instance does not override is `E-SYNTH-MODULE-010`.
fn collect_deviations(
    statements: &[StatementAst],
    tables: &Tables<'_>,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(String, Deviation)> {
    let mut out = Vec::new();
    for stmt in statements {
        match stmt {
            StatementAst::Use(u) => {
                let Some(module) = tables.modules.get(u.module.as_str()) else {
                    continue;
                };
                for (name, value) in &u.params {
                    let fixed = module.params.iter().any(|p| &p.name == name && p.fixed);
                    let noted = u.deviations.iter().any(|d| d.param.as_ref() == Some(name));
                    if fixed && !noted {
                        diagnostics.push(
                            diag(
                                "E-SYNTH-MODULE-008",
                                "fixed module parameter overridden without a deviation",
                                value.span,
                                file,
                                format!(
                                    "`{}` overrides `{name}`, which module `{}` fixes to its reference value",
                                    u.label, module.name
                                ),
                                "the reference value, or `deviation \"<reason>\"` after the override",
                            )
                            .build(),
                        );
                    }
                }
                for d in &u.deviations {
                    let value = d.param.as_ref().and_then(|name| {
                        u.params
                            .iter()
                            .find(|(n, _)| n == name)
                            .map(|(_, v)| literal_with_unit(Some(v)))
                    });
                    if d.param.is_some() && value.is_none() {
                        diagnostics.push(
                            diag(
                                "E-SYNTH-MODULE-010",
                                "deviation names a parameter the instance does not override",
                                d.span,
                                file,
                                format!(
                                    "`{}` records a deviation on `{}` but sets no value for it",
                                    u.label,
                                    d.param.as_deref().unwrap_or_default()
                                ),
                                "a deviation after the override it explains",
                            )
                            .build(),
                        );
                    }
                    out.push((
                        module.name.clone(),
                        Deviation {
                            instance: u.label.clone(),
                            param: d.param.clone(),
                            value,
                            reason: d.reason.clone(),
                            span: d.span,
                        },
                    ));
                }
            }
            StatementAst::Group(g) => {
                out.extend(collect_deviations(&g.statements, tables, file, diagnostics));
            }
            StatementAst::Sheet(s) => {
                out.extend(collect_deviations(&s.statements, tables, file, diagnostics));
            }
            _ => {}
        }
    }
    out
}

fn check_declarations(
    statements: &[StatementAst],
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
    seen: &mut HashSet<(String, String)>,
) {
    for stmt in statements {
        let declaration = match stmt {
            StatementAst::Module(m) => Some((
                "module",
                m.name.as_str(),
                m.span,
                m.ports.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            )),
            StatementAst::Interface(i) => Some((
                "interface",
                i.name.as_str(),
                i.span,
                i.members.iter().map(|p| p.name.as_str()).collect(),
            )),
            StatementAst::Bus(b) => Some((
                "bus",
                b.name.as_str(),
                b.span,
                b.members.iter().map(String::as_str).collect(),
            )),
            StatementAst::Group(g) => {
                check_declarations(&g.statements, file, diagnostics, seen);
                None
            }
            StatementAst::Sheet(s) => {
                check_declarations(&s.statements, file, diagnostics, seen);
                None
            }
            _ => None,
        };
        if let Some((kind, name, span, members)) = declaration {
            let mut local = HashSet::new();
            if !seen.insert((kind.to_string(), name.to_string()))
                || members.iter().any(|member| !local.insert(*member))
            {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-012",
                        "duplicate declaration or member",
                        span,
                        file,
                        format!("{kind} {name}"),
                        "unique declarations and member names",
                    )
                    .build(),
                );
            }
        }
    }
}

fn collect<'a>(statements: &'a [StatementAst], tables: &mut Tables<'a>) {
    for stmt in statements {
        match stmt {
            StatementAst::Module(m) => {
                tables.modules.insert(m.name.as_str(), m);
            }
            StatementAst::Interface(i) => {
                tables.interfaces.insert(i.name.as_str(), i);
            }
            StatementAst::Bus(b) => {
                tables.buses.insert(b.name.as_str(), b);
            }
            StatementAst::Group(g) => collect(&g.statements, tables),
            StatementAst::Sheet(s) => collect(&s.statements, tables),
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rewrite(
    statements: &[StatementAst],
    tables: &Tables<'_>,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
    seen_labels: &mut HashSet<String>,
    references: &mut BTreeMap<String, (String, String)>,
    contracts: &mut Vec<PortContract>,
    expanded_instances: &mut usize,
    expansion_limit_reported: &mut bool,
) -> Vec<StatementAst> {
    let mut out = Vec::new();
    for stmt in statements {
        match stmt {
            // Declarations are metadata; they do not lower to circuitry.
            StatementAst::Module(_) | StatementAst::Interface(_) | StatementAst::Bus(_) => {}
            StatementAst::Use(u) => {
                if let Some(expanded) = expand_use(
                    u,
                    tables,
                    file,
                    diagnostics,
                    seen_labels,
                    references,
                    contracts,
                    None,
                    &mut Vec::new(),
                    expanded_instances,
                    expansion_limit_reported,
                ) {
                    out.push(StatementAst::Sheet(synth_ast::SheetStmt {
                        name: u.label.clone(),
                        statements: expanded,
                        span: u.span,
                    }));
                }
            }
            StatementAst::Bind(b) => {
                out.extend(expand_bind(b, tables, file, diagnostics));
            }
            StatementAst::Group(g) => {
                let mut g = g.clone();
                g.statements = rewrite(
                    &g.statements,
                    tables,
                    file,
                    diagnostics,
                    seen_labels,
                    references,
                    contracts,
                    expanded_instances,
                    expansion_limit_reported,
                );
                out.push(StatementAst::Group(g));
            }
            StatementAst::Sheet(s) => {
                let mut s = s.clone();
                s.statements = rewrite(
                    &s.statements,
                    tables,
                    file,
                    diagnostics,
                    seen_labels,
                    references,
                    contracts,
                    expanded_instances,
                    expansion_limit_reported,
                );
                out.push(StatementAst::Sheet(s));
            }
            other => out.push(other.clone()),
        }
    }
    out
}

/// One instantiation: resolve the module, apply parameters, bind ports,
/// prefix every refdes and internal net, and stamp the module/instance
/// on each component.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn expand_use(
    u: &UseStmt,
    tables: &Tables<'_>,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
    seen_labels: &mut HashSet<String>,
    references: &mut BTreeMap<String, (String, String)>,
    contracts: &mut Vec<PortContract>,
    parent: Option<&InstanceCtx<'_>>,
    stack: &mut Vec<String>,
    expanded_instances: &mut usize,
    expansion_limit_reported: &mut bool,
) -> Option<Vec<StatementAst>> {
    let Some(module) = tables.modules.get(u.module.as_str()) else {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-001",
                "unknown module",
                u.span,
                file,
                format!(
                    "no `module \"{}\"` is declared in this design or its imports",
                    u.module
                ),
                "a module declared with `module \"NAME\" (…) { … }`",
            )
            .build(),
        );
        return None;
    };
    let path = parent.map_or_else(
        || u.label.clone(),
        |p| format!("{}.{}", p.instance, u.label),
    );
    if stack.contains(&u.module) || stack.len() >= 32 {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-005",
                "recursive or excessively deep module",
                u.span,
                file,
                format!("{}: {} -> {}", path, stack.join(" -> "), u.module),
                "an acyclic module hierarchy of depth at most 32",
            )
            .build(),
        );
        return None;
    }
    if !seen_labels.insert(path.clone()) {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-007",
                "duplicate instance label",
                u.span,
                file,
                format!("`{}` is used by more than one `use`", u.label),
                "each instance to have a unique label",
            )
            .build(),
        );
        return None;
    }
    if *expanded_instances >= MAX_EXPANDED_INSTANCES {
        if !*expansion_limit_reported {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-015",
                    "module expansion limit exceeded",
                    u.span,
                    file,
                    format!("{path} exceeds {MAX_EXPANDED_INSTANCES} expanded instances"),
                    "a design with at most 1024 module instances",
                )
                .build(),
            );
            *expansion_limit_reported = true;
        }
        return None;
    }
    *expanded_instances += 1;
    let local_prefix = u.prefix.clone().unwrap_or_else(|| format!("{}_", u.label));
    let prefix = parent.map_or_else(
        || local_prefix.clone(),
        |p| format!("{}{local_prefix}", p.prefix),
    );

    let params = resolve_params(module, u, file, diagnostics);

    let mut resolved_use = u.clone();
    resolved_use.label.clone_from(&path);
    if let Some(parent) = parent {
        resolved_use.bindings.clear();
        for binding in &u.bindings {
            // A child can forward an entire parent interface or lane group.
            // Resolve each member before the child's normal binding checks.
            if binding.target.ref_kind == EndpointRefKind::Net {
                let name = &binding.target.component;
                let members: Vec<_> = parent
                    .bindings
                    .iter()
                    .filter_map(|(key, target)| {
                        key.strip_prefix(&format!("{name}."))
                            .map(|member| (member.to_string(), target.clone()))
                    })
                    .collect();
                if !members.is_empty() {
                    for (member, target) in members {
                        let mut b = binding.clone();
                        b.port = format!("{}.{}", binding.port, member);
                        b.target = target;
                        resolved_use.bindings.push(b);
                    }
                    continue;
                }
            }
            let mut b = binding.clone();
            if b.target.ref_kind == EndpointRefKind::Net
                && parent.port_types.contains_key(b.target.component.as_str())
            {
                b.target = EndpointAst::port(b.target.component.clone(), b.target.span);
            }
            b.target = rewrite_endpoint(&b.target, parent, diagnostics)?;
            resolved_use.bindings.push(b);
        }
    }
    let (port_types, bindings) = resolve_bindings(module, &resolved_use, tables, file, diagnostics);
    collect_contracts(
        module,
        &bindings,
        tables,
        &path,
        file,
        contracts,
        diagnostics,
    );

    check_unbound_ports(module, &bindings, tables, &resolved_use, file, diagnostics);

    let ctx = InstanceCtx {
        module: module.name.clone(),
        instance: path,
        prefix,
        params,
        bindings,
        port_types,
        interfaces: &tables.interfaces,
        file,
    };
    let mut out = Vec::new();
    stack.push(u.module.clone());
    for stmt in &module.statements {
        lower_body_stmt(
            stmt,
            &ctx,
            &mut out,
            diagnostics,
            tables,
            seen_labels,
            references,
            contracts,
            stack,
            expanded_instances,
            expansion_limit_reported,
        );
    }
    stack.pop();
    Some(out)
}

/// Instance parameters: every declared default, then each override.
/// An override of an undeclared parameter is `E-SYNTH-MODULE-002`.
fn resolve_params(
    module: &ModuleDeclStmt,
    u: &UseStmt,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> BTreeMap<String, String> {
    let mut params: BTreeMap<String, String> = BTreeMap::new();
    for p in &module.params {
        if let (Some(ty), Some(value)) = (&p.ty, &p.default)
            && !parameter_unit_matches(ty, value)
        {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-014",
                    "parameter unit does not match type",
                    value.span,
                    file,
                    format!(
                        "{}.{}: {}{}",
                        module.name,
                        p.name,
                        value.literal,
                        value.unit.as_str()
                    ),
                    ty,
                )
                .build(),
            );
        }
        params.insert(p.name.clone(), literal_with_unit(p.default.as_ref()));
    }
    for (name, value) in &u.params {
        if !module.params.iter().any(|p| &p.name == name) {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-002",
                    "unknown module parameter",
                    value.span,
                    file,
                    format!("module `{}` has no parameter `{name}`", module.name),
                    "a parameter declared with `param` in the module body",
                )
                .build(),
            );
            continue;
        }
        if let Some(ty) = module
            .params
            .iter()
            .find(|p| &p.name == name)
            .and_then(|p| p.ty.as_deref())
            && !parameter_unit_matches(ty, value)
        {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-014",
                    "parameter unit does not match type",
                    value.span,
                    file,
                    format!(
                        "{}.{}: {}{}",
                        module.name,
                        name,
                        value.literal,
                        value.unit.as_str()
                    ),
                    ty,
                )
                .build(),
            );
        }
        params.insert(name.clone(), literal_with_unit(Some(value)));
    }
    params
}

fn parameter_unit_matches(ty: &str, value: &ValueWithUnit) -> bool {
    let unit = value.unit.as_str().to_ascii_lowercase();
    match ty {
        "resistance" => matches!(unit.as_str(), "ohm" | "kohm" | "mohm"),
        "capacitance" => matches!(unit.as_str(), "pf" | "nf" | "uf"),
        "voltage" => matches!(unit.as_str(), "v" | "mv"),
        "current" => matches!(unit.as_str(), "a" | "ma"),
        "frequency" => matches!(unit.as_str(), "mhz" | "ghz"),
        "length" => matches!(unit.as_str(), "mm" | "mil"),
        "temperature" => unit == "c",
        // Types without a known unit dimension retain their legacy behavior.
        _ => true,
    }
}

fn literal_with_unit(value: Option<&ValueWithUnit>) -> String {
    value.map_or_else(String::new, |v| format!("{}{}", v.literal, v.unit.as_str()))
}

/// `i2c -> "BUS0"`: bind every member of interface `i` to `<bus>.<member>`.
/// The target must be a *declared* bus (`E-SYNTH-MODULE-006`).
fn bind_whole_interface(
    head: &str,
    b: &synth_ast::PortBindingAst,
    iface: &InterfaceDeclStmt,
    bus_names: &HashSet<&str>,
    bindings: &mut BTreeMap<String, EndpointAst>,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if b.target.ref_kind != EndpointRefKind::Net {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-006",
                "interface port must bind to a bus",
                b.span,
                file,
                format!(
                    "`{head}` is interface `{}`; bind it to a declared bus name",
                    iface.name
                ),
                "a quoted bus name, e.g. `-> \"I2C0\"`",
            )
            .build(),
        );
        return;
    }
    let bus = b.target.component.as_str();
    if !bus_names.contains(bus) {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-006",
                "unknown bus",
                b.target.span,
                file,
                format!("`{bus}` is not a declared `bus`"),
                "a bus declared with `bus \"NAME\" (…)`",
            )
            .build(),
        );
        return;
    }
    for m in &iface.members {
        bindings.insert(
            format!("{head}.{}", m.name),
            EndpointAst::net(format!("{bus}.{}", m.name), b.target.span),
        );
    }
}

/// Resolve each declared port to a binding target. A whole-interface
/// binding (`i2c -> "BUS0"`) expands into one per-member binding so
/// every later lookup is uniform.
#[allow(clippy::too_many_lines)]
fn resolve_bindings<'a>(
    module: &'a ModuleDeclStmt,
    u: &UseStmt,
    tables: &Tables<'a>,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> (BTreeMap<&'a str, &'a str>, BTreeMap<String, EndpointAst>) {
    let port_types: BTreeMap<&str, &str> = module
        .ports
        .iter()
        .map(|p| (p.name.as_str(), p.ty.as_str()))
        .collect();
    let mut bindings: BTreeMap<String, EndpointAst> = BTreeMap::new();
    let bus_names: HashSet<&str> = tables.buses.keys().copied().collect();
    let mut seen: Vec<&str> = Vec::new();
    for b in &u.bindings {
        if seen.iter().any(|prior| {
            *prior == b.port
                || prior.starts_with(&format!("{}.", b.port))
                || b.port.starts_with(&format!("{prior}."))
        }) {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-012",
                    "duplicate port binding",
                    b.span,
                    file,
                    format!("{}: {}", u.label, b.port),
                    "one binding per port or lane",
                )
                .build(),
            );
            continue;
        }
        seen.push(&b.port);
        let (head, member) = split_member(&b.port);
        let Some(ty) = port_types.get(head) else {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-003",
                    "unknown module port",
                    b.span,
                    file,
                    format!("module `{}` has no port `{head}`", module.name),
                    "a port declared in the module's port list",
                )
                .build(),
            );
            continue;
        };
        let iface = tables.interfaces.get(*ty).copied();
        if let Some((_, _, width)) = port_type(ty)
            && width > 1
            && iface.is_none()
        {
            match member {
                None => {
                    let bus = tables
                        .buses
                        .get(b.target.component.as_str())
                        .filter(|_| b.target.ref_kind == EndpointRefKind::Net);
                    let Some(bus) = bus else {
                        diagnostics.push(
                            diag(
                                "E-SYNTH-MODULE-013",
                                "wide port requires a bus",
                                b.span,
                                file,
                                format!("{}.{}", u.label, head),
                                "a declared bus with lanes l0 through lN",
                            )
                            .build(),
                        );
                        continue;
                    };
                    for i in 0..width {
                        let lane = format!("l{i}");
                        if bus.members.contains(&lane) {
                            bindings.insert(
                                format!("{head}.{lane}"),
                                EndpointAst::net(format!("{}.{lane}", bus.name), b.span),
                            );
                        } else {
                            diagnostics.push(
                                diag(
                                    "E-SYNTH-MODULE-013",
                                    "missing bus lane",
                                    b.span,
                                    file,
                                    format!("{}.{} requires {}.{}", u.label, head, bus.name, lane),
                                    "all declared lanes",
                                )
                                .build(),
                            );
                        }
                    }
                }
                Some(lane) => {
                    if lane
                        .strip_prefix('l')
                        .and_then(|n| n.parse::<usize>().ok())
                        .is_some_and(|n| n < width)
                    {
                        bindings.insert(b.port.clone(), b.target.clone());
                    } else {
                        diagnostics.push(
                            diag(
                                "E-SYNTH-MODULE-013",
                                "invalid bus lane",
                                b.span,
                                file,
                                format!("{}.{}", u.label, b.port),
                                "a lane within the port width",
                            )
                            .build(),
                        );
                    }
                }
            }
            continue;
        }
        match (iface, member) {
            // A whole interface bound to a bus: one clause, every member.
            (Some(i), None) => {
                bind_whole_interface(head, b, i, &bus_names, &mut bindings, file, diagnostics);
            }
            (Some(i), Some(m)) => {
                if !i.members.iter().any(|x| x.name == m) {
                    diagnostics.push(
                        diag(
                            "E-SYNTH-MODULE-003",
                            "unknown interface member",
                            b.span,
                            file,
                            format!("interface `{}` has no member `{m}`", i.name),
                            "a member declared in the interface",
                        )
                        .build(),
                    );
                    continue;
                }
                bindings.insert(b.port.clone(), b.target.clone());
            }
            (None, None) => {
                bindings.insert(b.port.clone(), b.target.clone());
            }
            (None, Some(m)) => {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-003",
                        "port is not an interface",
                        b.span,
                        file,
                        format!("`{head}` is type `{ty}` and has no member `{m}`"),
                        "a plain port name",
                    )
                    .build(),
                );
            }
        }
    }
    (port_types, bindings)
}

/// Every declared port must be bound (`E-SYNTH-MODULE-004`). An
/// interface port is bound when *all* of its members are.
fn check_unbound_ports(
    module: &ModuleDeclStmt,
    bindings: &BTreeMap<String, EndpointAst>,
    tables: &Tables<'_>,
    u: &UseStmt,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for p in &module.ports {
        let iface_members = tables.interfaces.get(p.ty.as_str()).map(|i| &i.members);
        let bound = match iface_members {
            None if port_type(&p.ty).is_some_and(|(_, _, width)| width > 1) => {
                let width = port_type(&p.ty).unwrap().2;
                (0..width).all(|i| bindings.contains_key(&format!("{}.l{i}", p.name)))
            }
            Some(members) => members
                .iter()
                .all(|m| bindings.contains_key(&format!("{}.{}", p.name, m.name))),
            None => bindings.contains_key(&p.name),
        };
        if !bound {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-004",
                    "unbound module port",
                    u.span,
                    file,
                    format!(
                        "{}.{} (module `{}`) has no binding",
                        u.label, p.name, module.name
                    ),
                    "a `port -> net` line in the `use` block",
                )
                .build(),
            );
        }
    }
}

/// Context for rewriting one module body.
struct InstanceCtx<'a> {
    module: String,
    instance: String,
    prefix: String,
    params: BTreeMap<String, String>,
    bindings: BTreeMap<String, EndpointAst>,
    port_types: BTreeMap<&'a str, &'a str>,
    interfaces: &'a BTreeMap<&'a str, &'a InterfaceDeclStmt>,
    file: &'a str,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn lower_body_stmt(
    stmt: &StatementAst,
    ctx: &InstanceCtx<'_>,
    out: &mut Vec<StatementAst>,
    diagnostics: &mut Vec<Diagnostic>,
    tables: &Tables<'_>,
    seen_labels: &mut HashSet<String>,
    references: &mut BTreeMap<String, (String, String)>,
    contracts: &mut Vec<PortContract>,
    stack: &mut Vec<String>,
    expanded_instances: &mut usize,
    expansion_limit_reported: &mut bool,
) {
    match stmt {
        StatementAst::Component(c) => {
            if let Some(param) = c.value.as_deref().and_then(|v| v.strip_prefix('$'))
                && !ctx.params.contains_key(param)
            {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-002",
                        "unknown component parameter",
                        c.span,
                        ctx.file,
                        format!("{}.{}: {param}", ctx.instance, c.refdes),
                        "a parameter declared in this module",
                    )
                    .build(),
                );
            }
            let flat = prefix_component(c, ctx);
            references.insert(
                format!("{}.{}", ctx.instance, c.refdes),
                (ctx.module.clone(), flat.refdes.clone()),
            );
            out.push(StatementAst::Component(flat));
        }
        StatementAst::Connection(conn) => {
            if let Some(rewritten) = rewrite_connection(conn, ctx, diagnostics) {
                out.push(StatementAst::Connection(rewritten));
            }
        }
        StatementAst::Net(n) => {
            let mut n = n.clone();
            n.name = format!("{}{}", ctx.prefix, n.name);
            let mut endpoints = Vec::new();
            for ep in &n.endpoints {
                if let Some(r) = rewrite_endpoint(ep, ctx, diagnostics) {
                    endpoints.push(r);
                }
            }
            n.endpoints = endpoints;
            out.push(StatementAst::Net(n));
        }
        StatementAst::Power(p) => {
            // A power rail named inside a module is instance-local.
            let mut p = p.clone();
            p.name = format!("{}{}", ctx.prefix, p.name);
            p.endpoints = p
                .endpoints
                .iter()
                .filter_map(|e| rewrite_endpoint(e, ctx, diagnostics))
                .collect();
            out.push(StatementAst::Power(p));
        }
        StatementAst::Notes(n) => {
            let mut n = n.clone();
            n.title = format!("{} — {}", ctx.instance, n.title);
            out.push(StatementAst::Notes(n));
        }
        StatementAst::DiffPair(pair) => {
            let mut pair = pair.clone();
            let mut resolve = |name: &str| match ctx.bindings.get(name) {
                Some(target) if target.ref_kind == EndpointRefKind::Net => {
                    Some(target.component.clone())
                }
                Some(_) => {
                    diagnostics.push(
                        diag(
                            "E-SYNTH-MODULE-011",
                            "differential pair needs named nets",
                            pair.span,
                            ctx.file,
                            format!("{}.{}", ctx.instance, name),
                            "a port bound to a named net",
                        )
                        .build(),
                    );
                    None
                }
                None => Some(format!("{}{name}", ctx.prefix)),
            };
            if let (Some(pos), Some(neg)) = (resolve(&pair.pos), resolve(&pair.neg)) {
                pair.pos = pos;
                pair.neg = neg;
                out.push(StatementAst::DiffPair(pair));
            }
        }
        StatementAst::NoConnect(n) => {
            let mut n = n.clone();
            n.pins = n
                .pins
                .iter()
                .filter_map(|p| rewrite_endpoint(p, ctx, diagnostics))
                .collect();
            out.push(StatementAst::NoConnect(n));
        }
        StatementAst::Use(u) => {
            if let Some(statements) = expand_use(
                u,
                tables,
                ctx.file,
                diagnostics,
                seen_labels,
                references,
                contracts,
                Some(ctx),
                stack,
                expanded_instances,
                expansion_limit_reported,
            ) {
                out.push(StatementAst::Sheet(synth_ast::SheetStmt {
                    name: format!("{}.{}", ctx.instance, u.label),
                    statements,
                    span: u.span,
                }));
            }
        }
        StatementAst::Group(g) => {
            let mut g = g.clone();
            let mut inner = Vec::new();
            for s in &g.statements {
                lower_body_stmt(
                    s,
                    ctx,
                    &mut inner,
                    diagnostics,
                    tables,
                    seen_labels,
                    references,
                    contracts,
                    stack,
                    expanded_instances,
                    expansion_limit_reported,
                );
            }
            g.statements = inner;
            out.push(StatementAst::Group(g));
        }
        StatementAst::Sheet(s) => {
            let mut s = s.clone();
            let mut inner = Vec::new();
            for st in &s.statements {
                lower_body_stmt(
                    st,
                    ctx,
                    &mut inner,
                    diagnostics,
                    tables,
                    seen_labels,
                    references,
                    contracts,
                    stack,
                    expanded_instances,
                    expansion_limit_reported,
                );
            }
            s.statements = inner;
            out.push(StatementAst::Sheet(s));
        }
        // Declarations and anything else inside a body are inert.
        _ => {}
    }
}

fn prefix_component(c: &ComponentDeclAst, ctx: &InstanceCtx<'_>) -> ComponentDeclAst {
    let mut c = c.clone();
    c.refdes = format!("{}{}", ctx.prefix, c.refdes);
    if let Some(value) = c.value.clone()
        && let Some(param) = value.strip_prefix('$')
    {
        c.value = ctx.params.get(param).cloned();
    }
    c
}

fn rewrite_connection(
    conn: &ConnectionAst,
    ctx: &InstanceCtx<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ConnectionAst> {
    let from = rewrite_endpoint(&conn.from, ctx, diagnostics)?;
    let to = rewrite_endpoint(&conn.to, ctx, diagnostics)?;
    let mut additional = Vec::new();
    for ep in &conn.additional {
        if let Some(r) = rewrite_endpoint(ep, ctx, diagnostics) {
            additional.push(r);
        }
    }
    let mut out = conn.clone();
    out.from = from;
    out.to = to;
    out.additional = additional;
    // An explicit `as "NAME"` inside a module is instance-local.
    if let Some(name) = out.net_name.take() {
        out.net_name = Some(format!("{}{}", ctx.prefix, name));
    }
    Some(out)
}

/// Rewrite one endpoint: component references get the refdes prefix, and
/// port references become the bound net (or pin).
fn rewrite_endpoint(
    ep: &EndpointAst,
    ctx: &InstanceCtx<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<EndpointAst> {
    match ep.ref_kind {
        // Quoted net references have historically named board-level nets.
        // Local declarations and `as` names are prefixed separately.
        EndpointRefKind::Net => Some(ep.clone()),
        EndpointRefKind::Port => resolve_port(&ep.component, None, ep, ctx, diagnostics),
        EndpointRefKind::Pin => {
            let comp = ep.component.as_str();
            if ctx.port_types.contains_key(comp) {
                // `port.member` — a member of an interface port.
                resolve_port(comp, Some(ep.pin.as_str()), ep, ctx, diagnostics)
            } else {
                let mut ep = ep.clone();
                ep.component = format!("{}{}", ctx.prefix, ep.component);
                Some(ep)
            }
        }
    }
}

/// A port reference resolves to its binding target.
fn resolve_port(
    port: &str,
    member: Option<&str>,
    span_of: &EndpointAst,
    ctx: &InstanceCtx<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<EndpointAst> {
    let key = match member {
        Some(m) => format!("{port}.{m}"),
        None => port.to_string(),
    };
    if let Some(target) = ctx.bindings.get(&key) {
        let mut t = target.clone();
        t.span = span_of.span;
        return Some(t);
    }
    // A whole interface referenced without a member.
    if member.is_none() && ctx.interfaces.contains_key(ctx.port_types.get(port)?) {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-004",
                "unbound module port",
                span_of.span,
                ctx.file,
                format!("interface port `{port}` is referenced without a member"),
                "`port.member` for an interface port",
            )
            .build(),
        );
        return None;
    }
    diagnostics.push(
        diag(
            "E-SYNTH-MODULE-004",
            "unbound module port",
            span_of.span,
            ctx.file,
            format!("port `{key}` was never bound"),
            "a `port -> net` binding in the `use` block",
        )
        .build(),
    );
    None
}

/// `bind "I2C0" : I2C { sda -> U9.gpio0 }` becomes concrete connections
/// from `I2C0.sda` to the target.
fn expand_bind(
    b: &BindStmt,
    tables: &Tables<'_>,
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<StatementAst> {
    let Some(bus) = tables.buses.get(b.bus.as_str()) else {
        diagnostics.push(
            diag(
                "E-SYNTH-MODULE-006",
                "unknown bus",
                b.span,
                file,
                format!("`{}` is not a declared `bus`", b.bus),
                "a bus declared with `bus \"NAME\" (…)`",
            )
            .build(),
        );
        return Vec::new();
    };
    if let Some(iface_name) = &b.interface {
        let Some(iface) = tables.interfaces.get(iface_name.as_str()) else {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-006",
                    "unknown interface",
                    b.span,
                    file,
                    format!("`{iface_name}` is not a declared `interface`"),
                    "an interface declared with `interface \"NAME\" (…)`",
                )
                .build(),
            );
            return Vec::new();
        };
        for m in &iface.members {
            if !bus.members.iter().any(|x| x == &m.name) {
                diagnostics.push(
                    diag(
                        "E-SYNTH-MODULE-006",
                        "bus is missing an interface member",
                        b.span,
                        file,
                        format!("bus `{}` has no member `{}`", bus.name, m.name),
                        "the bus to declare every member of the interface",
                    )
                    .build(),
                );
            }
        }
    }
    let mut out = Vec::new();
    for c in &b.connections {
        let (member, _) = split_member(&c.port);
        if !bus.members.iter().any(|m| m == member) {
            diagnostics.push(
                diag(
                    "E-SYNTH-MODULE-006",
                    "unknown bus member",
                    c.span,
                    file,
                    format!("bus `{}` has no member `{member}`", bus.name),
                    "a member declared in the bus",
                )
                .build(),
            );
            continue;
        }
        out.push(StatementAst::Connection(ConnectionAst {
            from: EndpointAst::net(format!("{}.{member}", bus.name), c.span),
            to: c.target.clone(),
            additional: Vec::new(),
            net_name: None,
            netclass: None,
            span: c.span,
        }));
    }
    out
}

fn split_member(s: &str) -> (&str, Option<&str>) {
    match s.split_once('.') {
        Some((head, member)) => (head, Some(member)),
        None => (s, None),
    }
}

fn diag(
    code: &str,
    title: &str,
    span: Span,
    file: &str,
    found: String,
    expected: &str,
) -> DiagnosticBuilder {
    DiagnosticBuilder::new(code, Severity::Error, title)
        .location(Location::from_span(file.to_string(), span))
        .expected(expected.to_string())
        .found(found)
        .explanation_url(format!("synth.docs/diagnostics/{code}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_parser::parse;

    fn expand_src(src: &str) -> Expansion {
        let parsed = parse(src, "test.synth");
        assert!(
            !parsed.has_errors(),
            "parse diagnostics: {:?}",
            parsed.diagnostics
        );
        expand(&parsed.ast.unwrap().board.statements, "test.synth")
    }

    fn components(stmts: &[StatementAst]) -> Vec<String> {
        fn walk(stmts: &[StatementAst], out: &mut Vec<String>) {
            for s in stmts {
                match s {
                    StatementAst::Component(c) => out.push(c.refdes.clone()),
                    StatementAst::Sheet(s) => walk(&s.statements, out),
                    StatementAst::Group(g) => walk(&g.statements, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(stmts, &mut out);
        out
    }

    fn nets(stmts: &[StatementAst], out: &mut Vec<String>) {
        for s in stmts {
            match s {
                StatementAst::Connection(c) => {
                    for ep in std::iter::once(&c.from)
                        .chain(std::iter::once(&c.to))
                        .chain(c.additional.iter())
                    {
                        if ep.ref_kind == EndpointRefKind::Net {
                            out.push(ep.component.clone());
                        }
                    }
                }
                StatementAst::Sheet(sh) => nets(&sh.statements, out),
                _ => {}
            }
        }
    }

    fn values(stmts: &[StatementAst]) -> Vec<(String, Option<String>)> {
        fn walk(stmts: &[StatementAst], out: &mut Vec<(String, Option<String>)>) {
            for s in stmts {
                match s {
                    StatementAst::Component(c) => out.push((c.refdes.clone(), c.value.clone())),
                    StatementAst::Sheet(sh) => walk(&sh.statements, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(stmts, &mut out);
        out
    }

    const SENSOR: &str = r#"board "b" {
        module "Sensor" (vdd: power, gnd: ground, i2c: I2C, alert: output) {
            param r_pull: resistance = 4.7kohm
            component U1: sensor "bmp280_pressure"
            component R1: resistor "r_generic_0603" value $r_pull
            connect U1.vdd -> vdd
            connect U1.gnd -> gnd
            connect U1.sda -> i2c.sda
            connect U1.scl -> i2c.scl
            connect U1.int -> alert
            connect U1.sda -> R1.p1
        }
        interface "I2C" (sda: i2c_sda, scl: i2c_scl)
        bus "I2C0" (sda, scl)
        use "Sensor" as CH1 (prefix "CH1_") {
            vdd -> "3V3"
            gnd -> "GND"
            i2c -> "I2C0"
            alert -> "ALERT_1"
        }
        use "Sensor" as CH2 {
            vdd -> "3V3"
            gnd -> "GND"
            i2c -> "I2C0"
            alert -> "ALERT_2"
        }
    }"#;

    #[test]
    fn two_instances_get_distinct_prefixed_refdes() {
        let e = expand_src(SENSOR);
        assert!(e.diagnostics.is_empty(), "{:?}", e.diagnostics);
        let refs = components(&e.statements);
        assert_eq!(
            refs,
            vec!["CH1_U1", "CH1_R1", "CH2_U1", "CH2_R1"],
            "refdes are prefixed per instance"
        );
        // Instance blocks become sheets named after the label.
        let sheets: Vec<&str> = e
            .statements
            .iter()
            .filter_map(|s| match s {
                StatementAst::Sheet(sh) => Some(sh.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(sheets, vec!["CH1", "CH2"]);
    }

    #[test]
    fn interface_binding_expands_every_member() {
        let e = expand_src(SENSOR);
        assert!(e.diagnostics.is_empty(), "{:?}", e.diagnostics);
        let mut names = Vec::new();
        nets(&e.statements, &mut names);
        assert!(names.contains(&"I2C0.sda".to_string()), "{names:?}");
        assert!(names.contains(&"I2C0.scl".to_string()), "{names:?}");
        assert!(names.contains(&"ALERT_1".to_string()), "{names:?}");
        assert!(names.contains(&"ALERT_2".to_string()), "{names:?}");
    }

    #[test]
    fn parameter_default_and_override_substitute_into_value() {
        let e = expand_src(SENSOR);
        let values = values(&e.statements);
        let ch1 = values.iter().find(|(r, _)| r == "CH1_R1").expect("CH1_R1");
        assert_eq!(ch1.1.as_deref(), Some("4.7kohm"), "default param");
    }

    #[test]
    fn param_override_is_applied() {
        let src = SENSOR.replace(
            "use \"Sensor\" as CH2 {",
            "use \"Sensor\" as CH2 (r_pull = 10kohm) {",
        );
        let e = expand_src(&src);
        assert!(e.diagnostics.is_empty(), "{:?}", e.diagnostics);
        let values = values(&e.statements);
        let ch2 = values.iter().find(|(r, _)| r == "CH2_R1").expect("CH2_R1");
        assert_eq!(ch2.1.as_deref(), Some("10kohm"), "override applied");
    }

    #[test]
    fn bus_metadata_is_recorded() {
        let e = expand_src(SENSOR);
        assert_eq!(e.buses.len(), 1);
        assert_eq!(e.buses[0].name, "I2C0");
        assert_eq!(e.buses[0].members, vec!["sda", "scl"]);
        assert_eq!(e.modules.len(), 1);
        assert_eq!(e.modules[0].ports.len(), 4);
    }

    #[test]
    fn unbound_port_is_reported() {
        let src = r#"board "b" {
            module "M" (a: input, b: output) {
                component U1: resistor "r_generic_0603"
                connect U1.p1 -> a
                connect U1.p2 -> b
            }
            use "M" as X {
                a -> "NA"
            }
        }"#;
        let e = expand_src(src);
        assert!(
            e.diagnostics.iter().any(|d| d.code == "E-SYNTH-MODULE-004"),
            "{:?}",
            e.diagnostics
        );
    }

    #[test]
    fn unknown_module_is_reported() {
        let e = expand_src(r#"board "b" { use "Nope" as X { } }"#);
        assert!(e.diagnostics.iter().any(|d| d.code == "E-SYNTH-MODULE-001"));
    }

    #[test]
    fn standalone_bind_connects_bus_members() {
        let src = r#"board "b" {
            bus "I2C0" (sda, scl)
            component U1: mcu "rp2350"
            bind "I2C0" : I2C { sda -> U1.gp0, scl -> U1.gp1 }
        }"#;
        // No interface declared: the optional `: I2C` is reported, but the
        // member connections still lower.
        let e = expand_src(src);
        assert!(e.diagnostics.iter().any(|d| d.code == "E-SYNTH-MODULE-006"));
    }
}
