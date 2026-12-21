// SPDX-License-Identifier: Apache-2.0

//! Signal-integrity rules that read the **routed** copper, not the declared
//! geometry.
//!
//! `synth-validate` already checks a design's declared trace geometry against
//! an impedance target at compile time (`E-SYNTH-IMPEDANCE-*`). These rules are
//! the independent, post-route counterpart: they take whatever copper the
//! router actually produced — re-derived from the `Routing` shapes, never from
//! the router's own statistics — and check it against the same physical
//! models. A trace the exporter derived but the router ignored is exactly the
//! failure this catches.
//!
//! Both rules only fire on a design that asked for the constraint: an
//! impedance rule needs an `impedance` target and a stackup, a skew rule needs
//! a declared `max_skew`. A design that declares neither is unaffected, so the
//! release gate's zero-violation bar is unchanged for boards that never opted
//! in.

use std::collections::BTreeMap;

use synth_geometry::{Layer, Point, StackupProfile, StackupSource, mm_to_nm, nm_to_mm};
use synth_ir::{Board, Length, Net, NetId};
use synth_pcb::{Routing, Segment};

use crate::Violation;
use synth_geometry::profile::ManufacturerProfile;

/// The IPC-2221 width a class's declared `current` needs, in nm, or `None`
/// when the class declares no current.
///
/// Sized against the board's own manufacturer profile (its allowed
/// temperature rise) and the thinnest copper of its stackup, so the width
/// holds on every layer the router may pick. The exporter routes a class at
/// this width and `E-SYNTH-NETCLASS-002` compares it with the class's
/// impedance width, so both read the same number.
#[must_use]
pub fn class_ampacity_width_nm(board: &Board, class: &synth_ir::NetClass) -> Option<i64> {
    Some(current_width_nm(board, class.current?.0))
}

/// The IPC-2221 width `current_ua` needs on this board, in nm: at its
/// manufacturer profile's allowed temperature rise, on the thinnest copper of
/// its stackup, so the width holds on every layer the router may pick.
#[must_use]
pub fn current_width_nm(board: &Board, current_ua: i64) -> i64 {
    let profile = ManufacturerProfile::for_board(board);
    let delta_t_c =
        f64::from(i32::try_from(profile.ampacity_delta_t_milli_c).unwrap_or(10_000)) / 1000.0;
    let thickness_nm = StackupProfile::for_board(board)
        .layers
        .iter()
        .map(|layer| layer.copper_thickness.0)
        .min()
        .unwrap_or_else(|| mm_to_nm(0.035));
    required_width_nm(current_ua, thickness_nm, delta_t_c)
}

/// The outer-layer microstrip width a class's single-ended `impedance` target
/// needs over the declared stackup, in nm. `None` without a target, without a
/// declared stackup, or when no width the board's manufacturer profile allows
/// reaches the target: the derivation never goes below that profile's minimum
/// trace width (see [`ManufacturerProfile::impedance_derivation_floors_nm`]),
/// so a PCBWay board is never handed a JLC-only width.
#[must_use]
pub fn class_impedance_width_nm(board: &Board, class: &synth_ir::NetClass) -> Option<i64> {
    let impedance = class.impedance?;
    let outer = StackupProfile::declared(board)?.outer_microstrip_params()?;
    let min_width_mm = nm_to_mm(ManufacturerProfile::impedance_derivation_floors_nm(board).0);
    synth_geometry::derive_microstrip_width_mm(impedance.to_ohms(), &outer, min_width_mm)
        .ok()
        .map(mm_to_nm)
}

/// IPC-2221 external-layer ampacity: the width a trace needs to carry
/// `current_ua` with a `delta_t_c` rise over `thickness_nm` copper.
///
/// `A = (I / (k·ΔT^0.44))^(1/0.725)` gives the cross-section in mil², divided
/// by the copper thickness in mil to get the width. `k = 0.048` is the
/// external-layer constant. The result is a conservative starting point, not
/// a thermal simulation.
/// The constructor is public so the exporter can size a `current` net's trace
/// for the router, not only check it afterwards.
pub fn required_width_nm(current_ua: i64, thickness_nm: i64, delta_t_c: f64) -> i64 {
    #[allow(clippy::cast_precision_loss)]
    let current_a = current_ua as f64 / 1_000_000.0;
    let area_mil2 = (current_a / (0.048 * delta_t_c.powf(0.44))).powf(1.0 / 0.725);
    #[allow(clippy::cast_precision_loss)]
    let thickness_mil = (thickness_nm as f64 / 25_400.0).max(0.1);
    let width_mil = area_mil2 / thickness_mil;
    (width_mil * 25_400.0).round() as i64
}

/// Fractional deviation past which a routed impedance is a blocking error.
///
/// Matches the compile-time `E-SYNTH-IMPEDANCE-001` threshold. There is no
/// warning tier here because a [`Violation`] carries no severity: any
/// violation counts against the zero-DRC gate, so a rule must only fire when
/// the copper is genuinely wrong.
const ERROR_DEVIATION: f64 = 0.20;

/// The routed width and layer that carry the most copper for `net`.
///
/// A net's impedance is set by the trace that dominates it, so the longest
/// total length wins; ties break toward the lower layer index then the
/// narrower width, so the choice is deterministic for a given routing.
fn dominant_routing(routing: &Routing, net: NetId) -> Option<(Layer, i64)> {
    let mut by_key: BTreeMap<(Layer, i64), i64> = BTreeMap::new();
    for segment in routing.segments.iter().filter(|s| s.net == net) {
        let length_nm = (segment.end.x_nm - segment.start.x_nm).abs()
            + (segment.end.y_nm - segment.start.y_nm).abs();
        *by_key.entry((segment.layer, segment.width_nm)).or_default() += length_nm;
    }
    let mut entries: Vec<((Layer, i64), i64)> = by_key.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries.first().map(|(key, _)| *key)
}

/// The routed segment of `net` that falls furthest below the width its layer
/// needs, with the width that layer requires: `(segment, required_nm)`.
///
/// Ampacity is a per-cross-section limit, so a net is judged by its narrowest
/// segment: the neck sets the current density and the temperature rise however
/// much copper runs beside it. Each segment is compared against the width its
/// **own** layer's copper needs, not against the layer that carries most of the
/// net, so a thin inner layer is not measured at an outer layer's thickness.
///
/// No length allowance: a short neck reaches the same equilibrium temperature
/// as a long one, and there is no length at which IPC-2221 excuses it.
fn worst_shortfall(
    routing: &Routing,
    net: NetId,
    current_ua: i64,
    delta_t_c: f64,
    stackup: Option<&StackupProfile>,
) -> Option<(Segment, i64)> {
    routing
        .segments
        .iter()
        .filter(|segment| segment.net == net)
        .filter_map(|segment| {
            let thickness_nm = stackup
                .and_then(|s| s.geometry(segment.layer))
                .map_or_else(|| mm_to_nm(0.035), |g| g.copper_thickness.0);
            let required_nm = required_width_nm(current_ua, thickness_nm, delta_t_c);
            (segment.width_nm < required_nm).then_some((*segment, required_nm))
        })
        .max_by_key(|(segment, required_nm)| required_nm - segment.width_nm)
}

fn segments_for_net(routing: &Routing, net: NetId) -> Vec<synth_geometry::Point> {
    routing
        .segments
        .iter()
        .filter(|s| s.net == net)
        .flat_map(|s| [s.start, s.end])
        .collect()
}

/// Controlled-impedance copper check. Code: `E-SYNTH-DRC-012`.
///
/// For every `diff_pair` with an `impedance` target, estimate the impedance
/// the **routed** trace width gives on the layer it was routed on and compare
/// it with the target. Single-ended targets (a pair whose two halves are the
/// same net) use the microstrip/stripline model for the routed layer; a true
/// pair uses the coupled-microstrip model and the declared (or manufacturer
/// minimum) gap. An inner-layer pair returns no estimate from the coupled
/// model and is skipped rather than guessed at.
///
/// A leg with no copper is skipped: an unrouted net is `E-SYNTH-ROUTE-001`'s
/// concern, not this rule's.
///
/// Both a `diff_pair`'s `impedance` (differential, or single-ended when its
/// two halves are the same net) and a `netclass`'s `impedance` (single-ended)
/// feed this rule.
#[must_use]
pub fn check_controlled_impedance(
    board: &Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: &StackupProfile,
) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (positive, negative, _, impedance) in board.impedance_legs() {
        let partner = (positive.id != negative.id).then_some(negative);
        if let Some(v) = impedance_violation(
            board,
            routing,
            profile,
            stackup,
            positive,
            partner,
            impedance.to_ohms(),
        ) {
            violations.push(v);
        }
    }
    for class in &board.netclasses {
        let Some(impedance) = class.impedance else {
            continue;
        };
        for net in member_nets(board, class) {
            if let Some(v) = impedance_violation(
                board,
                routing,
                profile,
                stackup,
                net,
                None,
                impedance.to_ohms(),
            ) {
                violations.push(v);
            }
        }
    }
    violations
}

/// A controlled-impedance channel must carry an explicit fabrication
/// stackup. A standard/default stack can support an estimate, but cannot
/// qualify a channel and must not silently turn an omitted dielectric into a
/// pass. Code: `E-SYNTH-DRC-033`.
#[must_use]
pub fn check_channel_stackup(
    board: &Board,
    routing: &Routing,
    stackup: Option<&StackupProfile>,
) -> Vec<Violation> {
    if stackup.is_some_and(|profile| profile.source == StackupSource::Declared) {
        return Vec::new();
    }
    let mut violations = Vec::new();
    let mut covered = std::collections::BTreeSet::new();
    for (positive, negative, _, _) in board.impedance_legs() {
        if positive.id == negative.id {
            push_stackup_finding(board, routing, &mut violations, &[positive]);
            covered.insert(positive.id);
        } else {
            push_stackup_finding(board, routing, &mut violations, &[positive, negative]);
            covered.insert(positive.id);
            covered.insert(negative.id);
        }
    }
    for class in &board.netclasses {
        if class.impedance.is_none() {
            continue;
        }
        for net in member_nets(board, class) {
            if !covered.insert(net.id) {
                continue;
            }
            push_stackup_finding(board, routing, &mut violations, &[net]);
        }
    }
    violations
}

fn push_stackup_finding(
    board: &Board,
    routing: &Routing,
    violations: &mut Vec<Violation>,
    nets: &[&Net],
) {
    if nets.is_empty()
        || !nets
            .iter()
            .any(|net| routing.segments.iter().any(|segment| segment.net == net.id))
    {
        return;
    }
    let net_names = nets.iter().map(|net| net.name.as_str()).collect::<Vec<_>>();
    let endpoint_names = nets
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
    let routed_nm: i64 = nets.iter().map(|net| routing.length_for_net(net.id)).sum();
    violations.push(Violation {
        code: "E-SYNTH-DRC-033".to_string(),
        message: format!(
            "controlled-impedance channel {} has no declared fabrication dielectric stackup; endpoints [{}], evidence: {} nm routed copper",
            net_names.join(" / "),
            endpoint_names.join(", "),
            routed_nm
        ),
        witness: nets
            .iter()
            .flat_map(|net| segments_for_net(routing, net.id))
            .collect(),
        nets: nets.iter().map(|net| net.id).collect(),
        components: endpoint_names
            .iter()
            .filter_map(|endpoint| endpoint.split('.').next().map(str::to_owned))
            .collect(),
        pos_mm: None,
        suggested_override: None,
    });
}

/// One controlled net's routed impedance check, or `None` when it is on
/// target or cannot be estimated.
fn impedance_violation(
    board: &Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: &StackupProfile,
    positive: &Net,
    partner: Option<&Net>,
    target: f64,
) -> Option<Violation> {
    let (layer, width_nm) = dominant_routing(routing, positive.id)?;
    if let Some(partner) = partner {
        // A pair is only meaningfully checked once both halves carry copper.
        dominant_routing(routing, partner.id)?;
    }
    let is_pair = partner.is_some();
    let actual = if is_pair {
        let gap_nm = board
            .declared_clearance(positive)
            .map_or(profile.min_copper_clearance_nm, |l| l.0);
        stackup.coupled_zdiff(layer, width_nm, gap_nm)?
    } else {
        stackup.z0(layer, width_nm)?.z0_ohms
    };
    let deviation = (actual - target).abs() / target.max(1.0);
    if deviation <= ERROR_DEVIATION {
        return None;
    }

    let subject = partner.map_or_else(
        || format!("net `{}`", positive.name),
        |p| format!("pair `{}`/`{}`", positive.name, p.name),
    );
    let expected = if is_pair {
        stackup
            .coupled_for_z0(
                layer,
                target,
                profile.min_trace_width_nm,
                profile.min_copper_clearance_nm,
            )
            .ok()
            .map(|g| format!("about {:.3} mm wide", g.width_mm))
    } else {
        stackup
            .width_for_z0(layer, target, profile.min_trace_width_nm)
            .ok()
            .map(|w| format!("about {:.3} mm wide", w.to_mm()))
    };
    let mut nets = vec![positive.id];
    nets.extend(partner.map(|p| p.id));
    let pos_mm = routing
        .segments
        .iter()
        .find(|s| s.net == positive.id)
        .map(|s| (nm_to_mm(s.start.x_nm), nm_to_mm(s.start.y_nm)));
    Some(Violation {
        code: "E-SYNTH-DRC-012".to_string(),
        message: format!(
            "{subject} is routed {:.3} mm wide on {}; that gives {actual:.1} ohm, \
             {:.0} percent off the {target:.1} ohm target{}",
            nm_to_mm(width_nm),
            layer.name(),
            deviation * 100.0,
            expected.map_or(String::new(), |e| format!(
                " (the target needs {e} on this stackup)"
            )),
        ),
        witness: segments_for_net(routing, positive.id),
        nets,
        components: Vec::new(),
        pos_mm,
        suggested_override: None,
    })
}

/// Nets joined to `class` by a `class "…"` declaration.
fn member_nets<'a>(
    board: &'a Board,
    class: &'a synth_ir::NetClass,
) -> impl Iterator<Item = &'a Net> {
    board
        .nets
        .iter()
        .filter(move |n| n.netclass.as_deref() == Some(class.name.as_str()))
}

/// Ampacity check. Code: `E-SYNTH-DRC-015`.
///
/// Every net that carries a known current must be routed at least the
/// IPC-2221 width for that current over the layer's copper thickness (the
/// board stackup's when one is available, else 1 oz). The current is the one
/// its `netclass` declares, or else the one the parts on the board draw
/// through the rail ([`synth_ir::current::rail_currents`]): so a rail is
/// judged by what it feeds without the design having to say. A rail flooded as
/// a `plane` carries its current in the plane, so its tracks are not judged.
///
/// The verdict is the net's **narrowest** routed segment, not the width that
/// carries most of its length: a 0.2 mm neck on a 3 mm rail is where the
/// temperature rise is set. The violation names that segment, its layer, its
/// length and its position. A via is copper too, but a narrower via is
/// [`check_via_current`]'s finding, not a trace neck's.
#[must_use]
pub fn check_ampacity(
    board: &Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: Option<&StackupProfile>,
) -> Vec<Violation> {
    #[allow(clippy::cast_precision_loss)] // milli-degrees → degrees
    let delta_t_c = profile.ampacity_delta_t_milli_c as f64 / 1000.0;
    let drawn = synth_ir::current::rail_currents(board);
    let mut violations = Vec::new();
    for net in &board.nets {
        let class = net
            .netclass
            .as_deref()
            .and_then(|name| board.netclasses.iter().find(|class| class.name == name));
        if class.is_some_and(|class| class.plane) {
            continue;
        }
        let (current_ua, why, fix) = match class.and_then(|class| class.current) {
            Some(current) => (current.0, String::new(), String::new()),
            None => match drawn.get(&net.id) {
                #[allow(clippy::cast_possible_truncation)] // mA → µA, far below i64::MAX
                Some(rail) => (
                    (rail.ma * 1000.0).round() as i64,
                    format!(" for {}", rail.described()),
                    format!(
                        "; give it a netclass with `current {:.2}A` so it is routed that wide",
                        rail.ma / 1000.0
                    ),
                ),
                None => continue,
            },
        };
        let Some((neck, required_nm)) =
            worst_shortfall(routing, net.id, current_ua, delta_t_c, stackup)
        else {
            continue;
        };
        #[allow(clippy::cast_precision_loss)] // µA → A
        let amps = current_ua as f64 / 1e6;
        #[allow(clippy::cast_precision_loss)] // nm → mm; board coordinates are far below 2^53
        let run_mm = ((neck.end.x_nm - neck.start.x_nm) as f64)
            .hypot((neck.end.y_nm - neck.start.y_nm) as f64)
            / 1e6;
        violations.push(Violation {
            code: "E-SYNTH-DRC-015".to_string(),
            message: format!(
                "net `{}` is routed {:.3} mm wide on {} over a {run_mm:.3} mm run; carrying \
                 {amps:.2} A{why} needs about {:.3} mm at a {} C rise{fix}",
                net.name,
                nm_to_mm(neck.width_nm),
                neck.layer.name(),
                nm_to_mm(required_nm),
                delta_t_c,
            ),
            witness: vec![neck.start, neck.end],
            nets: vec![net.id],
            components: Vec::new(),
            pos_mm: Some((nm_to_mm(neck.start.x_nm), nm_to_mm(neck.start.y_nm))),
            suggested_override: None,
        });
    }
    violations
}

/// Differential-pair length-match check. Code: `E-SYNTH-DRC-014`.
///
/// Sums the routed copper on each half of every `diff_pair` that declares a
/// `max_skew` and flags a pair whose halves differ by more than that. Computed
/// from the emitted segments, so it holds regardless of what a router reported
/// about its own length matching. A half with no copper is skipped.
#[must_use]
pub fn check_diff_pair_skew(board: &Board, routing: &Routing) -> Vec<Violation> {
    let mut violations = Vec::new();
    for pair in &board.diff_pairs {
        let Some(max_skew) = pair.max_skew else {
            continue;
        };
        let [(_, Some(positive)), (_, Some(negative))] = board.diff_pair_legs(pair) else {
            continue;
        };
        if positive.id == negative.id {
            continue;
        }
        let positive_len = routing.length_for_net(positive.id);
        let negative_len = routing.length_for_net(negative.id);
        if positive_len == 0 || negative_len == 0 {
            continue;
        }
        let skew = (positive_len - negative_len).abs();
        if skew <= max_skew.0 {
            continue;
        }
        violations.push(Violation {
            code: "E-SYNTH-DRC-014".to_string(),
            message: format!(
                "pair `{}`/`{}` is length-matched to {:.3} mm, longer than the {:.3} mm \
                 maximum skew",
                positive.name,
                negative.name,
                nm_to_mm(skew),
                Length(max_skew.0).to_mm(),
            ),
            witness: Vec::new(),
            nets: vec![positive.id, negative.id],
            components: Vec::new(),
            pos_mm: None,
            suggested_override: None,
        });
    }
    violations
}

/// The common interval projected onto the first net in the ordered pair.
struct CoupledRun {
    overlap_nm: i64,
    gap_nm: i64,
    start: Point,
    end: Point,
    layer: Layer,
}

fn min_max(a: i64, b: i64) -> (i64, i64) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Clip parallel, axis-aligned segments to the interval used by the
/// coupling test. Order the witness along the positive axis so reversing
/// a segment or changing the input order leaves the marker in place.
fn parallel_run(a: &Segment, b: &Segment, coupling_nm: i64) -> Option<CoupledRun> {
    if a.layer != b.layer {
        return None;
    }
    let horizontal = a.start.y_nm == a.end.y_nm && b.start.y_nm == b.end.y_nm;
    let vertical = a.start.x_nm == a.end.x_nm && b.start.x_nm == b.end.x_nm;
    if !horizontal && !vertical {
        return None;
    }
    let along = |p: Point| if horizontal { p.x_nm } else { p.y_nm };
    let across = |p: Point| if horizontal { p.y_nm } else { p.x_nm };
    let gap_nm = (across(a.start) - across(b.start)).abs() - i64::midpoint(a.width_nm, b.width_nm);
    if !(0..=coupling_nm).contains(&gap_nm) {
        return None;
    }
    let (a_lo, a_hi) = min_max(along(a.start), along(a.end));
    let (b_lo, b_hi) = min_max(along(b.start), along(b.end));
    let lo = a_lo.max(b_lo);
    let hi = a_hi.min(b_hi);
    if lo >= hi {
        return None;
    }
    let axis = across(if a.net.0 <= b.net.0 { a.start } else { b.start });
    let point = |v| {
        if horizontal {
            Point::new(v, axis)
        } else {
            Point::new(axis, v)
        }
    };
    Some(CoupledRun {
        overlap_nm: hi - lo,
        gap_nm,
        start: point(lo),
        end: point(hi),
        layer: a.layer,
    })
}

/// Edge-coupling (crosstalk) check. Code: `W-SYNTH-DRC-013` — a **warning**.
///
/// Two foreign nets whose traces run parallel on the same layer, within
/// one dielectric height (`StackupProfile`), for at least the profile's
/// `crosstalk_run_multiple` dielectric heights are flagged as a coupling risk.
/// The mutual inductance and capacitance of a long close run couple more energy
/// than a short one, so run length gates the warning, and the multiple is a
/// profile knob rather than a hard-coded constant.
///
/// Advisory because how much coupling is acceptable depends on the signalling
/// scheme and cannot be judged from geometry alone. At most one warning is
/// emitted per net pair, for its worst run, so a dense board does not flood.
#[must_use]
pub fn check_edge_coupling(
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: &StackupProfile,
) -> Vec<Violation> {
    let run_multiple = profile.crosstalk_run_multiple;
    // Per net pair (ordered), the strongest coupled run.
    let mut worst: BTreeMap<(NetId, NetId), CoupledRun> = BTreeMap::new();
    for i in 0..routing.segments.len() {
        for j in (i + 1)..routing.segments.len() {
            let a = &routing.segments[i];
            let b = &routing.segments[j];
            if a.net == b.net {
                continue;
            }
            let Some(height_nm) = stackup.geometry(a.layer).map(|g| g.dielectric_height.0) else {
                continue;
            };
            let Some(run) = parallel_run(a, b, height_nm) else {
                continue;
            };
            if run.overlap_nm < run_multiple * height_nm {
                continue;
            }
            let key = if a.net.0 <= b.net.0 {
                (a.net, b.net)
            } else {
                (b.net, a.net)
            };
            if worst
                .get(&key)
                .is_none_or(|current| run.overlap_nm > current.overlap_nm)
            {
                worst.insert(key, run);
            }
        }
    }
    worst
        .into_iter()
        .map(|((first, second), run)| Violation {
            code: "W-SYNTH-DRC-013".to_string(),
            message: format!(
                "nets {} and {} run parallel for {:.1} mm on {} {:.3} mm apart, within a \
                 dielectric height; risk of crosstalk",
                first.0,
                second.0,
                nm_to_mm(run.overlap_nm),
                run.layer.name(),
                nm_to_mm(run.gap_nm),
            ),
            witness: vec![run.start, run.end],
            nets: vec![first, second],
            components: Vec::new(),
            pos_mm: Some((nm_to_mm(run.start.x_nm), nm_to_mm(run.start.y_nm))),
            suggested_override: None,
        })
        .collect()
}

/// Copper clearance assumed between a signal via and the ground via beside it,
/// for the least distance at which the two can sit.
pub const RETURN_VIA_CLEARANCE_NM: i64 = 200_000;

/// The window around a signal via in which W-SYNTH-DRC-016 looks for a ground
/// return via, along either axis: the stackup's thickest dielectric, never
/// smaller than the least distance at which a ground via can sit beside the
/// signal via, its pad width plus the copper clearance. A stackup with a thin
/// prepreg would otherwise leave a window that holds a ground via only in a
/// corner, however much room the board has.
#[must_use]
pub fn return_via_window_nm(stackup_reach_nm: i64, via_pad_nm: i64) -> i64 {
    stackup_reach_nm.max(via_pad_nm + RETURN_VIA_CLEARANCE_NM)
}

/// Return-via treatment shared by pre-route consumers and W-SYNTH-DRC-016.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnViaRole {
    Ground,
    DcRail,
    /// DRC still reports a missing return on a slow net. Repair skips it.
    Slow,
    Medium,
    Signal,
}

/// Classify from the compiled topology, including fast-edge evidence.
#[must_use]
pub fn return_via_roles(board: &Board) -> BTreeMap<NetId, ReturnViaRole> {
    let ground = ground_net_ids(board);
    let (critical, proven_fast) = return_path_net_classes(board);
    let rails = dc_rail_net_ids(board, &proven_fast);
    let medium = medium_net_ids(board);
    board
        .nets
        .iter()
        .map(|net| {
            let role = if ground.contains(&net.id) {
                ReturnViaRole::Ground
            } else if rails.contains(&net.id) {
                ReturnViaRole::DcRail
            } else if medium.contains(&net.id) {
                ReturnViaRole::Medium
            } else if critical.contains(&net.id) {
                ReturnViaRole::Signal
            } else {
                ReturnViaRole::Slow
            };
            (net.id, role)
        })
        .collect()
}

/// Base reach before applying the manufactured via diameter and clearance floor.
#[must_use]
pub fn return_via_dielectric_nm(stackup: &StackupProfile) -> i64 {
    stackup
        .layers
        .iter()
        .map(|layer| layer.dielectric_height.0)
        .max()
        .unwrap_or_else(|| mm_to_nm(1.6))
}

/// Return-path via check. Code: `W-SYNTH-DRC-016` — a **warning**.
///
/// A via that takes a signal to another layer needs a ground return via close
/// by: return current follows the signal's reference plane, and when the signal
/// changes layers that plane is interrupted, so the return has to jump too. A
/// signal via with no ground via within the stackup's thickest dielectric is a
/// discontinuity a fast edge radiates from.
///
/// A supply rail is not checked: it is DC, and its return is its decoupling.
/// A rail whose pins prove a fast edge, such as a switching node, still is.
///
/// Advisory because the current path is only inferred from geometry and whether
/// a discontinuity matters depends on the edge rate. Needs a declared stackup
/// (the distance is a property of the dielectric), like the other
/// signal-integrity rules; skipped without one.
#[must_use]
pub fn check_return_path_vias(
    board: &Board,
    routing: &Routing,
    stackup: &StackupProfile,
) -> Vec<Violation> {
    let roles = return_via_roles(board);
    let is_ground = |net_id: NetId| roles.get(&net_id) == Some(&ReturnViaRole::Ground);
    if !board.nets.iter().any(|net| is_ground(net.id)) {
        // No ground net at all: the discontinuity is the missing plane, which
        // is the design's, not this via's.
        return Vec::new();
    }
    let ground_vias: Vec<Point> = routing
        .vias
        .iter()
        .filter(|via| is_ground(via.net))
        .map(|via| via.at)
        .collect();
    let radius_nm = return_via_dielectric_nm(stackup);
    let via_pad_nm = routing
        .vias
        .iter()
        .map(|via| via.pad_diameter_nm)
        .max()
        .unwrap_or_else(|| mm_to_nm(0.6));
    let radius_nm = return_via_window_nm(radius_nm, via_pad_nm);
    let mut out = Vec::new();
    for via in &routing.vias {
        let radius_nm = match roles.get(&via.net) {
            Some(ReturnViaRole::Ground | ReturnViaRole::DcRail) => continue,
            Some(ReturnViaRole::Medium) => radius_nm.max(MEDIUM_EDGE_WINDOW_NM),
            _ => radius_nm,
        };
        let has_return = ground_vias.iter().any(|ground| {
            (ground.x_nm - via.at.x_nm).abs() <= radius_nm
                && (ground.y_nm - via.at.y_nm).abs() <= radius_nm
        });
        if !has_return {
            out.push(Violation {
                code: "W-SYNTH-DRC-016".to_string(),
                message: format!(
                    "net {} changes layers at ({:.2}, {:.2}) mm with no ground return via within \
                     {:.2} mm, so the return current has to jump reference planes",
                    via.net.0,
                    nm_to_mm(via.at.x_nm),
                    nm_to_mm(via.at.y_nm),
                    nm_to_mm(radius_nm),
                ),
                witness: vec![via.at],
                nets: vec![via.net],
                components: Vec::new(),
                pos_mm: Some((nm_to_mm(via.at.x_nm), nm_to_mm(via.at.y_nm))),
                suggested_override: None,
            });
        }
    }
    out
}

/// The nets the return-path check treats as ground: by topology first, then by
/// the name or pin-name heuristic the exporter uses for plane detection. The
/// registry types ground pins `power_input`, not `ground_reference`, so the
/// domain map alone misses most grounds.
fn ground_net_ids(board: &Board) -> std::collections::BTreeSet<NetId> {
    let domains = synth_ir::infer_power_domains(board);
    board
        .nets
        .iter()
        .filter(|net| {
            domains
                .get(net.id)
                .is_some_and(synth_ir::PowerDomainKind::is_ground)
                || net_name_or_pin_is_ground(board, net)
        })
        .map(|net| net.id)
        .collect()
}

/// Names of the nets the return-path check treats as ground, for a repair pass
/// that sees only the board file. A net called `POWER_RETURN` is ground here
/// when its pins are, though its name says nothing.
#[must_use]
pub fn ground_net_names(board: &Board) -> Vec<String> {
    let ground = ground_net_ids(board);
    board
        .nets
        .iter()
        .filter(|net| ground.contains(&net.id))
        .map(|net| net.name.clone())
        .collect()
}

/// Whether a net is ground by name (`gnd`, `vss`, `0v`) or by the name of a
/// connected pin. Mirrors the exporter's plane-net classifier, so a return via
/// is judged against the same ground the planes are built from.
pub(crate) fn net_name_or_pin_is_ground(board: &Board, net: &Net) -> bool {
    is_ground_name(&net.name)
        || net.endpoints.iter().any(|endpoint| {
            board
                .component(endpoint.component)
                .and_then(|component| component.part.as_ref())
                .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
                .is_some_and(|pin| is_ground_name(&pin.name))
        })
}

/// Names of the nets whose layer changes the return-path repair must not leave
/// without a ground via.
///
/// The only evidence that a net changes slowly is the design saying so: a
/// `netclass` with `edge_rate slow`. Pin types cannot supply it, because a
/// generic `output` or `bidirectional` pin carries a fast SPI, USB or timer
/// edge exactly as readily as a slow GPIO, and a net with no class at all is
/// even less known. So every signal net whose class does not declare a slow
/// edge is critical, and the unknown case blocks. Ground nets are the return
/// path themselves and are not signals that need one.
///
/// A slow declaration is not an override of the pin evidence: a clock, a
/// differential pair, an RF or analog net or a switching node on an inductor
/// stays critical whatever its class says, because those edges are fast by
/// construction.
#[must_use]
pub fn return_path_critical_net_names(board: &Board) -> Vec<String> {
    let (critical, _) = return_path_net_classes(board);
    board
        .nets
        .iter()
        .filter(|net| critical.contains(&net.id))
        .map(|net| net.name.clone())
        .collect()
}

/// The least window, in nanometres, in which a net that declares `edge_rate
/// medium` looks for its ground return via. Edges no faster than 0.3 ns have
/// their knee at 0.35 / 0.3 ns, about 1.2 GHz; a wavelength there in FR4 of
/// relative permittivity 4.3 is about 124 mm, and a return via within a twentieth
/// of it, 6 mm, keeps the loop short against the edge. The stackup's dielectric
/// still sets the floor: the window is never narrower than a fast net's.
pub const MEDIUM_EDGE_WINDOW_NM: i64 = 6_000_000;

/// Names of the nets that declare `edge_rate medium` and that nothing else
/// proves fast. They keep the return-via requirement, and look for the via in
/// [`MEDIUM_EDGE_WINDOW_NM`].
#[must_use]
pub fn return_path_medium_net_names(board: &Board) -> Vec<String> {
    medium_net_ids(board)
        .iter()
        .filter_map(|id| board.net(*id).map(|net| net.name.clone()))
        .collect()
}

fn medium_net_ids(board: &Board) -> std::collections::BTreeSet<NetId> {
    let medium: std::collections::BTreeSet<&str> = board
        .netclasses
        .iter()
        .filter(|class| class.edge_rate == Some(synth_ir::EdgeRate::Medium))
        .map(|class| class.name.as_str())
        .collect();
    let (_, proven_fast) = return_path_net_classes(board);
    board
        .nets
        .iter()
        .filter(|net| !proven_fast.contains(&net.id))
        .filter(|net| {
            net.netclass
                .as_deref()
                .is_some_and(|name| medium.contains(name))
        })
        .map(|net| net.id)
        .collect()
}

/// The nets held to a return via, and among them the ones the design's pins
/// prove fast.
fn return_path_net_classes(
    board: &Board,
) -> (
    std::collections::BTreeSet<NetId>,
    std::collections::BTreeSet<NetId>,
) {
    use synth_registry::{ElectricalType, PinCapability};
    let mut proven_fast: std::collections::BTreeSet<NetId> = std::collections::BTreeSet::new();
    let slow: std::collections::BTreeSet<&str> = board
        .netclasses
        .iter()
        .filter(|class| class.edge_rate == Some(synth_ir::EdgeRate::Slow))
        .map(|class| class.name.as_str())
        .collect();
    // Ground is the return path itself, not a signal that needs one. It is
    // found by topology and pin name, not by the net's name: `POWER_RETURN`
    // says nothing.
    let ground = ground_net_ids(board);
    // A differential pin or pair is fast unless the net's class says otherwise in as
    // many words: `edge_rate medium` is a declared edge time of at least 0.3 ns, which
    // the design answers for, so it stands in for what the differential pin or pair
    // implies. A clock, RF or analog pin, a crystal or a switching node is physical
    // evidence of a fast edge, and no declaration replaces it.
    let medium: std::collections::BTreeSet<&str> = board
        .netclasses
        .iter()
        .filter(|class| class.edge_rate == Some(synth_ir::EdgeRate::Medium))
        .map(|class| class.name.as_str())
        .collect();
    let domains = synth_ir::infer_power_domains(board);
    let mut critical: std::collections::BTreeSet<NetId> = board
        .nets
        .iter()
        .filter(|net| !ground.contains(&net.id))
        .filter(|net| {
            net.netclass
                .as_deref()
                .is_none_or(|name| !slow.contains(name))
        })
        .map(|net| net.id)
        .collect();
    for net in &board.nets {
        let pin_of = |endpoint: &synth_ir::NetEndpoint| {
            board
                .component(endpoint.component)
                .and_then(|component| component.part.as_ref())
                .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
        };
        // A pin that declares itself a switch node marks its net, whatever else
        // sits on it.
        let switch_pin = net.endpoints.iter().any(|endpoint| {
            pin_of(endpoint)
                .is_some_and(|pin| pin.capabilities.contains(&PinCapability::SwitchNode))
        });
        let at_inductor = !switch_pin && inductor_marks_switching(board, net, &ground, &domains);
        let declared_medium = net
            .netclass
            .as_deref()
            .is_some_and(|name| medium.contains(name));
        let rides_fast = switch_pin
            || at_inductor
            || net.endpoints.iter().any(|endpoint| {
                let Some(component) = board.component(endpoint.component) else {
                    return false;
                };
                let crystal = component.kind == "crystal";
                pin_of(endpoint).is_some_and(|pin| match pin.electrical_type {
                    ElectricalType::DifferentialPositive | ElectricalType::DifferentialNegative => {
                        !declared_medium
                    }
                    ElectricalType::Clock | ElectricalType::Rf | ElectricalType::Analog => true,
                    // A bare crystal's terminals are passive, and the
                    // oscillator pins they meet are often typed plain input
                    // and output, so the crystal itself marks the net.
                    ElectricalType::Passive => crystal,
                    _ => false,
                })
            });
        if rides_fast {
            critical.insert(net.id);
            proven_fast.insert(net.id);
        }
    }
    for pair in &board.diff_pairs {
        for (_, leg) in board.diff_pair_legs(pair) {
            if let Some(net) = leg {
                critical.insert(net.id);
                let declared_medium = net
                    .netclass
                    .as_deref()
                    .is_some_and(|name| medium.contains(name));
                if !declared_medium {
                    proven_fast.insert(net.id);
                }
            }
        }
    }
    // A DC supply rail is held to its ground by its decoupling, not by a via
    // beside each layer change, and carries no edge of its own: a return via
    // there takes room from the signals that need one (absmach/synth#280).
    // A rail whose pins prove a fast edge (a switching node) stays held.
    let rails = dc_rail_net_ids(board, &proven_fast);
    critical.retain(|id| !rails.contains(id));
    (critical, proven_fast)
}

/// Whether an inductor marks `net` as the node a regulator switches.
///
/// It does, except on three kinds of net:
///
/// - its filtered side: the net the output capacitors hold to ground carries
///   the ripple current of the inductor as a rail, not a fast edge;
/// - a net whose only inductor is a ferrite bead, which filters a supply;
/// - a supply that comes from elsewhere, such as a USB input whose first
///   capacitor sits past its filter. A regulator may type the node it switches
///   as a power output, so a rail that meets such a pin is not let off.
fn inductor_marks_switching(
    board: &Board,
    net: &synth_ir::Net,
    ground: &std::collections::BTreeSet<NetId>,
    domains: &synth_ir::PowerDomainMap,
) -> bool {
    let has = |test: &dyn Fn(&synth_ir::Component) -> bool| {
        net.endpoints
            .iter()
            .any(|endpoint| board.component(endpoint.component).is_some_and(test))
    };
    let from_regulator = net.endpoints.iter().any(|endpoint| {
        board
            .pin(endpoint.component, endpoint.pin)
            .is_some_and(|pin| pin.electrical_type == synth_registry::ElectricalType::PowerOutput)
    });
    let supply = !from_regulator
        && domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_rail);
    let inductor = has(&|c| {
        c.kind == "inductor"
            && !c
                .part
                .as_ref()
                .is_some_and(synth_ir::current::is_ferrite_bead)
    });
    let filtered = has(&|c| {
        c.kind == "capacitor"
            && board.nets.iter().any(|other| {
                other.id != net.id
                    && ground.contains(&other.id)
                    && other.endpoints.iter().any(|e| e.component == c.id)
            })
    });
    inductor && !supply && !filtered
}

/// Supply rails by power-domain inference, and the nets they feed through a
/// fuse, ferrite bead or filter inductor, less any net whose pins prove a fast
/// edge. Inference knows a rail by its name or its source, so it misses the far
/// side of such a part, which is no less DC: a PLL supply behind a bead, or an
/// input behind its fuse.
fn dc_rail_net_ids(
    board: &Board,
    proven_fast: &std::collections::BTreeSet<NetId>,
) -> std::collections::BTreeSet<NetId> {
    let domains = synth_ir::infer_power_domains(board);
    let is_ground = |id| {
        domains
            .get(id)
            .is_some_and(synth_ir::PowerDomainKind::is_ground)
    };
    let mut queue: Vec<NetId> = board
        .nets
        .iter()
        .filter(|net| {
            domains
                .get(net.id)
                .is_some_and(synth_ir::PowerDomainKind::is_rail)
        })
        .map(|net| net.id)
        .collect();
    let mut rails = std::collections::BTreeSet::new();
    while let Some(id) = queue.pop() {
        // A switching node ends the walk: what lies past it is not this rail.
        if proven_fast.contains(&id) || is_ground(id) || !rails.insert(id) {
            continue;
        }
        let Some(net) = board.net(id) else {
            continue;
        };
        for endpoint in &net.endpoints {
            let in_series = board.component(endpoint.component).is_some_and(|c| {
                !c.dnp
                    && c.part.as_ref().is_some_and(|p| {
                        p.pins.len() == 2 && matches!(p.kind.as_str(), "fuse" | "inductor")
                    })
            });
            if in_series {
                let far = synth_ir::PinId(u32::from(endpoint.pin.0 == 0));
                queue.extend(
                    board
                        .nets_containing(endpoint.component, far)
                        .map(|(id, _)| id),
                );
            }
        }
    }
    rails
}

/// Whether a net or pin name is a ground: it contains `gnd` or `vss`, or is
/// `0v`, in any case. The one rule the return-path check, the exporter's plane
/// classifier and the router's ground-via passes share, so `VSSA` and `VSS_IO`
/// are ground to all of them.
#[must_use]
pub fn is_ground_name(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("gnd") || text.contains("vss") || text == "0v"
}

/// Copper resistivity, ohm-metres.
const COPPER_RESISTIVITY: f64 = 1.68e-8;

/// Power-integrity check. Code: `W-SYNTH-DRC-017` — a **warning**.
///
/// A net that declares a `current` has the resistance of its routed copper
/// summed from the track geometry (length, width, and the layer's copper
/// thickness from the stackup) and turned into an IR drop `I·R`. Above the
/// budget a rail sags under load. Advisory: the sum treats a net's tracks in
/// series, so a net with parallel paths is over-estimated, and the budget is a
/// default rather than the design's own. Needs a declared stackup for the
/// copper thickness, like the other physics rules.
#[must_use]
#[allow(clippy::cast_precision_loss)] // nm → f64 metres; magnitudes are far below 2^53
pub fn check_ir_drop(
    board: &Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
    stackup: &StackupProfile,
) -> Vec<Violation> {
    let budget_mv = profile.ir_drop_budget_mv as f64;
    let mut violations = Vec::new();
    for class in &board.netclasses {
        let Some(current) = class.current else {
            continue;
        };
        // A plane carries the current as a sheet, so summing the routed traces
        // would wildly over-estimate the drop; the breakout resistance is the
        // planner's to bound, not this rule's.
        if class.plane {
            continue;
        }
        for net in member_nets(board, class) {
            let mut resistance_ohms = 0.0_f64;
            for segment in routing.segments.iter().filter(|s| s.net == net.id) {
                let thickness_nm = stackup
                    .geometry(segment.layer)
                    .map_or_else(|| mm_to_nm(0.035), |geometry| geometry.copper_thickness.0);
                // Euclidean length, not Manhattan: a diagonal track is up to
                // ~41% shorter than abs(dx)+abs(dy), so Manhattan overestimates
                // its resistance and can raise a false W-SYNTH-DRC-017.
                let dx_nm = (segment.end.x_nm - segment.start.x_nm) as f64;
                let dy_nm = (segment.end.y_nm - segment.start.y_nm) as f64;
                let length_m = dx_nm.hypot(dy_nm) / 1e9;
                let area_m2 = (segment.width_nm as f64 / 1e9) * (thickness_nm as f64 / 1e9);
                if area_m2 > 0.0 {
                    resistance_ohms += COPPER_RESISTIVITY * length_m / area_m2;
                }
            }
            if resistance_ohms <= 0.0 {
                continue;
            }
            let drop_mv = current.to_amps() * resistance_ohms * 1000.0;
            if drop_mv <= budget_mv {
                continue;
            }
            violations.push(Violation {
                code: "W-SYNTH-DRC-017".to_string(),
                message: format!(
                    "net `{}` drops about {drop_mv:.0} mV carrying {:.2} A over {resistance_ohms:.3} \
                     ohm of copper, above the {budget_mv:.0} mV budget",
                    net.name,
                    current.to_amps(),
                ),
                witness: segments_for_net(routing, net.id),
                nets: vec![net.id],
                components: Vec::new(),
                pos_mm: routing
                    .segments
                    .iter()
                    .find(|s| s.net == net.id)
                    .map(|s| (nm_to_mm(s.start.x_nm), nm_to_mm(s.start.y_nm))),
                suggested_override: None,
            });
        }
    }
    violations
}

/// Routed-length budget check. Code: `E-SYNTH-DRC-018`.
///
/// A net whose `netclass` declares `max_length` must not exceed it once routed.
/// This is the length half of a propagation-delay budget: on a known stackup
/// delay is proportional to length, so a length target is the same statement as
/// a delay target without a separate time unit. Only classes that declare a
/// length are checked.
#[must_use]
pub fn check_net_length(board: &Board, routing: &Routing) -> Vec<Violation> {
    let mut violations = Vec::new();
    for class in &board.netclasses {
        let Some(max_length) = class.max_length else {
            continue;
        };
        for net in member_nets(board, class) {
            let routed_nm = routing.length_for_net(net.id);
            if routed_nm <= max_length.0 {
                continue;
            }
            violations.push(Violation {
                code: "E-SYNTH-DRC-018".to_string(),
                message: format!(
                    "net `{}` is routed {:.1} mm, longer than the {:.1} mm the class allows",
                    net.name,
                    nm_to_mm(routed_nm),
                    max_length.to_mm(),
                ),
                witness: segments_for_net(routing, net.id),
                nets: vec![net.id],
                components: Vec::new(),
                pos_mm: routing
                    .segments
                    .iter()
                    .find(|s| s.net == net.id)
                    .map(|s| (nm_to_mm(s.start.x_nm), nm_to_mm(s.start.y_nm))),
                suggested_override: None,
            });
        }
    }
    violations
}

/// Bus/group length-match check. Code: `E-SYNTH-DRC-019`.
///
/// Every net in a class that declares `max_skew` must be routed within that of
/// the class's other members: the routed lengths are compared and the spread
/// (longest minus shortest) must not exceed the budget. This is what a matched
/// bus — DDR, a parallel interface — needs, beyond the per-pair skew of
/// `E-SYNTH-DRC-014`. Nets with no copper are not counted.
#[must_use]
pub fn check_group_skew(board: &Board, routing: &Routing) -> Vec<Violation> {
    let mut violations = Vec::new();
    for class in &board.netclasses {
        let Some(max_skew) = class.max_skew else {
            continue;
        };
        let lengths: Vec<(NetId, i64)> = member_nets(board, class)
            .map(|net| (net.id, routing.length_for_net(net.id)))
            .filter(|(_, length)| *length > 0)
            .collect();
        if lengths.len() < 2 {
            continue;
        }
        let longest = lengths.iter().map(|(_, length)| *length).max().unwrap_or(0);
        let shortest = lengths.iter().map(|(_, length)| *length).min().unwrap_or(0);
        let spread = longest - shortest;
        if spread <= max_skew.0 {
            continue;
        }
        violations.push(Violation {
            code: "E-SYNTH-DRC-019".to_string(),
            message: format!(
                "class `{}` has a {:.1} mm length spread, wider than the {:.1} mm it allows",
                class.name,
                nm_to_mm(spread),
                max_skew.to_mm(),
            ),
            witness: lengths
                .iter()
                .flat_map(|(net, _)| segments_for_net(routing, *net))
                .collect(),
            nets: lengths.iter().map(|(net, _)| *net).collect(),
            components: Vec::new(),
            pos_mm: None,
            suggested_override: None,
        });
    }
    violations
}

/// Layer-pin check. Code: `E-SYNTH-DRC-023`.
///
/// A net whose `netclass` declares `layers` must be routed only on those
/// layers. The export states the pin as a KiCad custom rule and the router is
/// asked to honour it, but neither is evidence: this reads the copper. A
/// controlled-impedance pair pinned to the outer layer its width was derived
/// for and routed on an inner one is the case it exists for, so it blocks.
///
/// A via on a class with two or more layers is how the net changes between
/// them, which its segments already show. A class held to one layer has no
/// layer to change to, and a through via puts copper on every layer, so any
/// via on such a net is a violation of its own, whatever the segments say.
#[must_use]
pub fn check_layer_pins(board: &Board, routing: &Routing) -> Vec<Violation> {
    let mut violations = Vec::new();
    for class in &board.netclasses {
        if class.layers.is_empty() {
            continue;
        }
        for net in member_nets(board, class) {
            if class.layers.len() == 1 {
                violations.extend(single_layer_vias(routing, net, class));
            }
            let off: Vec<&Segment> = routing
                .segments
                .iter()
                .filter(|s| s.net == net.id)
                .filter(|s| !class.layers.iter().any(|layer| layer == s.layer.name()))
                .collect();
            let Some(first) = off.first() else {
                continue;
            };
            let mut used: Vec<&str> = off.iter().map(|s| s.layer.name()).collect();
            used.sort_unstable();
            used.dedup();
            violations.push(Violation {
                code: "E-SYNTH-DRC-023".to_string(),
                message: format!(
                    "net `{}` is routed on {}, but netclass `{}` allows only {}",
                    net.name,
                    used.join(", "),
                    class.name,
                    class.layers.join(", "),
                ),
                witness: off.iter().flat_map(|s| [s.start, s.end]).collect(),
                nets: vec![net.id],
                components: Vec::new(),
                pos_mm: Some((nm_to_mm(first.start.x_nm), nm_to_mm(first.start.y_nm))),
                suggested_override: None,
            });
        }
    }
    violations
}

/// The `E-SYNTH-DRC-023` finding for vias on a net whose class allows one
/// layer, or `None` when it has none.
fn single_layer_vias(
    routing: &Routing,
    net: &Net,
    class: &synth_ir::NetClass,
) -> Option<Violation> {
    let vias: Vec<Point> = routing
        .vias
        .iter()
        .filter(|v| v.net == net.id)
        .map(|v| v.at)
        .collect();
    let first = *vias.first()?;
    Some(Violation {
        code: "E-SYNTH-DRC-023".to_string(),
        message: format!(
            "net `{}` has {} via(s), but netclass `{}` allows only {}; a through via \
             puts copper on every layer",
            net.name,
            vias.len(),
            class.name,
            class.layers.join(", "),
        ),
        witness: vias,
        nets: vec![net.id],
        components: Vec::new(),
        pos_mm: Some((nm_to_mm(first.x_nm), nm_to_mm(first.y_nm))),
        suggested_override: None,
    })
}

/// Current a single via is assumed to carry, in amps (a 0.3 mm drill at a
/// 10 °C rise, a conservative rule of thumb).
const VIA_CURRENT_LIMIT_A: f64 = 1.5;

/// Per-via current check. Code: `W-SYNTH-DRC-020` — a **warning**.
///
/// A net that declares a `current` spreads it across its vias. If the current
/// divided by the number of vias on the net exceeds [`VIA_CURRENT_LIMIT_A`],
/// the vias are a bottleneck a wider trace will not fix. Assumes the vias share
/// the current evenly, which is optimistic when they sit on one path; advisory.
#[must_use]
pub fn check_via_current(board: &Board, routing: &Routing) -> Vec<Violation> {
    let mut violations = Vec::new();
    for class in &board.netclasses {
        let Some(current) = class.current else {
            continue;
        };
        for net in member_nets(board, class) {
            let vias = routing.vias.iter().filter(|via| via.net == net.id).count();
            if vias == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss)] // a board has far fewer vias than 2^53
            let per_via = current.to_amps() / vias as f64;
            if per_via <= VIA_CURRENT_LIMIT_A {
                continue;
            }
            violations.push(Violation {
                code: "W-SYNTH-DRC-020".to_string(),
                message: format!(
                    "net `{}` carries {:.2} A through {vias} via(s), about {per_via:.2} A each, \
                     above the {VIA_CURRENT_LIMIT_A:.1} A a via is assumed to take",
                    net.name,
                    current.to_amps(),
                ),
                witness: routing
                    .vias
                    .iter()
                    .filter(|via| via.net == net.id)
                    .map(|via| via.at)
                    .collect(),
                nets: vec![net.id],
                components: Vec::new(),
                pos_mm: routing
                    .vias
                    .iter()
                    .find(|via| via.net == net.id)
                    .map(|via| (nm_to_mm(via.at.x_nm), nm_to_mm(via.at.y_nm))),
                suggested_override: None,
            });
        }
    }
    violations
}
