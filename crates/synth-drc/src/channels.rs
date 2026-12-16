// SPDX-License-Identifier: Apache-2.0

//! Auditable, routed-copper evidence for constrained signal channels.
//!
//! These numbers are geometry-derived estimates, not a field solver. Anything
//! outside the model (package delay, plane continuity, crosstalk and PI) is
//! reported as unknown so a report cannot be mistaken for SI sign-off.

use serde::{Deserialize, Serialize};
use synth_geometry::{Layer, Point, StackupProfile, StackupSource, TraceModel, nm_to_mm};
use synth_ir::{Board, DielectricConstant, Length, Net, NetId, Stackup, StackupLayer};
use synth_pcb::{Routing, Segment, Via};

/// Version of the deterministic channel estimation method.
pub const CHANNEL_MODEL_VERSION: &str = "synth-channel-v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelReport {
    pub model_version: String,
    pub profile: String,
    pub stackup_source: Option<StackupSource>,
    pub channels: Vec<ChannelEvidence>,
    /// Geometric reference-plane continuity findings from KiCad readback.
    pub reference_plane_findings: Vec<String>,
    /// Reasons continuity was not checked for some returned copper.
    pub reference_plane_notes: Vec<String>,
    /// Analyses that this geometry-only report does not perform.
    pub external_analysis_required: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelEvidence {
    pub name: String,
    pub kind: ChannelKind,
    pub nets: Vec<String>,
    /// `REFDES.PIN` endpoints from the design IR, not router claims.
    pub endpoints: Vec<String>,
    pub routed_length_mm: Vec<f64>,
    pub estimated_delay_ps: Vec<Option<f64>>,
    pub length_budget_mm: Option<f64>,
    /// Remaining maximum-length allowance, one value per routed net.
    pub length_margin_mm: Vec<Option<f64>>,
    pub skew_mm: Option<f64>,
    pub skew_budget_mm: Option<f64>,
    /// Positive means remaining allowance; negative means the budget failed.
    pub skew_margin_mm: Option<f64>,
    pub via_count: usize,
    /// Lower bound: each distinct copper layer after the first requires at
    /// least one transition. Via spans are not represented by `Routing`.
    pub minimum_layer_transitions: usize,
    pub evidence: Vec<String>,
    pub unknowns: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    DifferentialPair,
    MatchedGroup,
}

#[derive(Debug, Clone, Copy)]
struct ChannelBudgets {
    skew_nm: Option<i64>,
    length_nm: Option<i64>,
}

/// Derive channel evidence from final routed copper and declared design
/// constraints. Missing or default stackup data is represented as unknown.
#[must_use]
pub fn report(
    board: &Board,
    routing: &Routing,
    stackup: Option<&StackupProfile>,
    profile_name: &str,
) -> ChannelReport {
    let mut channels = Vec::new();
    for pair in &board.diff_pairs {
        let [(_, Some(pos)), (_, Some(neg))] = board.diff_pair_legs(pair) else {
            continue;
        };
        if pos.id == neg.id {
            continue;
        }
        let budget = pair.max_skew.map(|v| v.0);
        channels.push(evidence(
            board,
            routing,
            stackup,
            format!("{} / {}", pos.name, neg.name),
            ChannelKind::DifferentialPair,
            &[pos, neg],
            ChannelBudgets {
                skew_nm: budget,
                length_nm: None,
            },
        ));
    }
    for class in &board.netclasses {
        let nets: Vec<&Net> = board
            .nets
            .iter()
            .filter(|net| net.netclass.as_deref() == Some(class.name.as_str()))
            .collect();
        if nets.len() < 2 || (class.max_skew.is_none() && class.max_length.is_none()) {
            continue;
        }
        channels.push(evidence(
            board,
            routing,
            stackup,
            class.name.clone(),
            ChannelKind::MatchedGroup,
            &nets,
            ChannelBudgets {
                skew_nm: class.max_skew.map(|v| v.0),
                length_nm: class.max_length.map(|v| v.0),
            },
        ));
    }
    channels.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.kind.cmp(&b.kind)));
    ChannelReport {
        model_version: CHANNEL_MODEL_VERSION.to_string(),
        profile: profile_name.to_string(),
        stackup_source: stackup.map(|s| s.source),
        channels,
        reference_plane_findings: Vec::new(),
        reference_plane_notes: vec![
            "reference-plane continuity requires parsed KiCad pours and is unavailable from router geometry alone".into(),
        ],
        external_analysis_required: vec![
            "versioned fabricator timing/impedance tolerance source is not recorded".into(),
            "package and connector delay extraction".into(),
            "3D electromagnetic/channel simulation and crosstalk analysis".into(),
            "power integrity and simultaneous-switching analysis".into(),
            "fabricator stackup and reference-plane continuity confirmation".into(),
        ],
    }
}

/// Rebuild routed copper from a parsed KiCad board before producing the same
/// channel report. Unknown net names, layers or unreadable tracks are errors;
/// silently dropping them would make a re-import appear cleaner than the PCB.
pub fn report_from_kicad(
    board: &Board,
    pcb: &crate::pcb_read::PcbBoard,
    profile_name: &str,
) -> Result<ChannelReport, Vec<String>> {
    let mut errors = Vec::new();
    if pcb.track_unread > 0 {
        errors.push(format!(
            "{} KiCad track(s) could not be read",
            pcb.track_unread
        ));
    }
    let mut routing = Routing::default();
    for segment in pcb.segments.iter().chain(&pcb.arc_chords) {
        let Some(net) = readback_net(board, pcb, segment.net, segment.net_name.as_deref()) else {
            errors.push(format!(
                "track on {} with net {:?} / {:?} has no matching Synth net",
                segment.layer, segment.net_name, segment.net
            ));
            continue;
        };
        let Some(layer) = readback_layer(&segment.layer) else {
            errors.push(format!(
                "track uses unsupported copper layer `{}`",
                segment.layer
            ));
            continue;
        };
        routing.segments.push(Segment {
            net,
            layer,
            start: Point::new(segment.start.x_nm, segment.start.y_nm),
            end: Point::new(segment.end.x_nm, segment.end.y_nm),
            width_nm: segment.width_nm,
        });
    }
    for via in &pcb.vias {
        let Some(net) = readback_net(board, pcb, via.net, via.net_name.as_deref()) else {
            errors.push(format!(
                "KiCad via with net {:?} / {:?} has no matching Synth net",
                via.net_name, via.net
            ));
            continue;
        };
        routing.vias.push(Via {
            net,
            at: Point::new(via.at.x_nm, via.at.y_nm),
            drill_nm: via.drill_nm,
            pad_diameter_nm: via.size_nm,
        });
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let imported_stackup = stackup_from_kicad(pcb);
    let mut report = report(board, &routing, imported_stackup.as_ref(), profile_name);
    add_plane_findings(board, pcb, &mut report);
    Ok(report)
}

fn add_plane_findings(board: &Board, pcb: &crate::pcb_read::PcbBoard, report: &mut ChannelReport) {
    let plane = crate::plane_split::check_plane_split(board, pcb);
    report.reference_plane_findings = plane
        .violations
        .iter()
        .map(|finding| {
            let affected: Vec<_> = board
                .nets
                .iter()
                .filter(|net| finding.nets.contains(&net.id))
                .collect();
            let endpoints = affected
                .iter()
                .flat_map(|net| {
                    net.endpoints.iter().filter_map(|endpoint| {
                        board
                            .components
                            .iter()
                            .find(|component| component.id == endpoint.component)
                            .map(|component| format!("{}.{}", component.refdes, endpoint.pin.0))
                    })
                })
                .collect::<Vec<_>>();
            let witness = finding
                .witness
                .iter()
                .map(|point| {
                    format!(
                        "({:.3}, {:.3}) mm",
                        nm_to_mm(point.x_nm),
                        nm_to_mm(point.y_nm)
                    )
                })
                .collect::<Vec<_>>();
            format!(
                "{}: {}; nets [{}]; endpoints [{}]; copper witness [{}]",
                finding.code,
                finding.message,
                affected
                    .iter()
                    .map(|net| net.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                endpoints.join(", "),
                witness.join(", ")
            )
        })
        .collect();
    report.reference_plane_notes = plane.notes;
}

/// Read the declared physical stackup from a KiCad board. No standard
/// fallback is used: absence or incomplete dielectric data remains unknown.
#[must_use]
pub fn stackup_from_kicad(pcb: &crate::pcb_read::PcbBoard) -> Option<StackupProfile> {
    stackup_from_entries(pcb.stackup.as_deref()?)
}

fn stackup_from_entries(entries: &[crate::pcb_read::StackupEntry]) -> Option<StackupProfile> {
    let layers = entries
        .iter()
        .map(|entry| match entry {
            crate::pcb_read::StackupEntry::Copper { thickness_nm } if *thickness_nm > 0 => {
                Some(StackupLayer::Copper {
                    thickness: Length(*thickness_nm),
                    source_span: synth_diagnostics::Span::new(0, 0),
                })
            }
            crate::pcb_read::StackupEntry::Insulator {
                thickness_nm,
                er: Some(er),
                material,
                ..
            } if *thickness_nm > 0 && er.is_finite() && *er > 0.0 => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
                let er_millionths = (er * 1_000_000.0).round() as i64;
                Some(StackupLayer::Insulator {
                    thickness: Length(*thickness_nm),
                    er: DielectricConstant(er_millionths),
                    material: material.clone(),
                    source_span: synth_diagnostics::Span::new(0, 0),
                })
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    StackupProfile::from_stackup(&Stackup {
        layers,
        source_span: synth_diagnostics::Span::new(0, 0),
    })
}

fn readback_net(
    board: &Board,
    pcb: &crate::pcb_read::PcbBoard,
    code: Option<u32>,
    name: Option<&str>,
) -> Option<NetId> {
    let name = code
        .and_then(|value| pcb.nets.get(&value).map(String::as_str))
        .or(name)?;
    board
        .nets
        .iter()
        .find(|net| net.name == name)
        .map(|net| net.id)
}

fn readback_layer(name: &str) -> Option<Layer> {
    match name {
        "F.Cu" => Some(Layer::Top),
        "B.Cu" => Some(Layer::Bottom),
        "In1.Cu" => Some(Layer::Inner1),
        "In2.Cu" => Some(Layer::Inner2),
        "In3.Cu" => Some(Layer::Inner3),
        "In4.Cu" => Some(Layer::Inner4),
        "In5.Cu" => Some(Layer::Inner5),
        "In6.Cu" => Some(Layer::Inner6),
        _ => None,
    }
}

fn evidence(
    board: &Board,
    routing: &Routing,
    stackup: Option<&StackupProfile>,
    name: String,
    kind: ChannelKind,
    nets: &[&Net],
    budgets: ChannelBudgets,
) -> ChannelEvidence {
    let mut endpoints = Vec::new();
    let mut lengths = Vec::new();
    let mut delays = Vec::new();
    let mut length_margins = Vec::new();
    let mut via_count = 0;
    let mut transitions = 0;
    let mut layer_evidence = Vec::new();
    for net in nets {
        for endpoint in &net.endpoints {
            if let Some(component) = board.components.iter().find(|c| c.id == endpoint.component) {
                endpoints.push(format!("{}.{}", component.refdes, endpoint.pin.0));
            }
        }
        let length_nm = routing.length_for_net(net.id);
        lengths.push(nm_to_mm(length_nm));
        let delay = stackup.and_then(|s| estimated_delay_ps(s, routing, net.id));
        delays.push(delay);
        length_margins.push(budgets.length_nm.map(|budget| nm_to_mm(budget - length_nm)));
        let net_vias = routing.vias.iter().filter(|via| via.net == net.id).count();
        via_count += net_vias;
        let layers: std::collections::BTreeSet<_> = routing
            .segments
            .iter()
            .filter(|segment| segment.net == net.id)
            .map(|segment| segment.layer)
            .collect();
        let net_transitions = layers.len().saturating_sub(1);
        transitions += net_transitions;
        layer_evidence.push(format!(
            "{}: {length_nm} nm routed copper, {} via(s), {} routed copper layer(s)",
            net.name,
            net_vias,
            layers.len()
        ));
    }
    endpoints.sort();
    endpoints.dedup();
    let skew_nm = if lengths.len() >= 2 {
        Some(
            (lengths.iter().copied().fold(f64::MIN, f64::max)
                - lengths.iter().copied().fold(f64::MAX, f64::min))
                * 1_000_000.0,
        )
    } else {
        None
    };
    let budget_mm = budgets.skew_nm.map(nm_to_mm);
    let skew_mm = skew_nm.map(|v| v / 1_000_000.0);
    let margin = match (budget_mm, skew_mm) {
        (Some(budget), Some(skew)) => Some(budget - skew),
        _ => None,
    };
    let mut unknowns = Vec::new();
    if stackup.is_none() {
        unknowns.push("dielectric stackup omitted; propagation delay is unknown".into());
    } else if stackup.is_some_and(|s| s.source == StackupSource::Default) {
        unknowns.push("stackup is a default estimate, not a declared fabrication stackup".into());
    }
    if delays.iter().any(Option::is_none) {
        unknowns
            .push("one or more layer-specific propagation delays could not be estimated".into());
    }
    unknowns.push("package, connector and component-pin delays are not modeled".into());
    unknowns.push("via barrel delay and actual layer span are not modeled".into());
    unknowns.push("layer-transition count is a lower bound from routed copper layers".into());
    unknowns.push(
        "field-level return path and crosstalk remain unknown; see geometric reference-plane findings and notes".into(),
    );
    ChannelEvidence {
        name,
        kind,
        nets: nets.iter().map(|n| n.name.clone()).collect(),
        endpoints,
        routed_length_mm: lengths,
        estimated_delay_ps: delays,
        length_budget_mm: budgets.length_nm.map(nm_to_mm),
        length_margin_mm: length_margins,
        skew_mm,
        skew_budget_mm: budget_mm,
        skew_margin_mm: margin,
        via_count,
        minimum_layer_transitions: transitions,
        evidence: layer_evidence,
        unknowns,
    }
}

fn estimated_delay_ps(stackup: &StackupProfile, routing: &Routing, net: NetId) -> Option<f64> {
    let mut delay = 0.0;
    let mut found = false;
    for segment in routing.segments.iter().filter(|s| s.net == net) {
        let layer = stackup.geometry(segment.layer)?;
        let distance_nm = (segment.end.x_nm - segment.start.x_nm).abs()
            + (segment.end.y_nm - segment.start.y_nm).abs();
        // First-order quasi-TEM estimate: ~3.336 ps/mm * sqrt(Er).
        #[allow(clippy::cast_precision_loss)]
        let er = layer.er.0 as f64 / 1_000_000.0;
        let effective_er = match layer.trace_model {
            TraceModel::Microstrip => f64::midpoint(er, 1.0),
            TraceModel::Stripline => er,
        };
        delay += nm_to_mm(distance_nm) * 3.336 * effective_er.sqrt();
        found = true;
    }
    found.then_some(delay)
}
