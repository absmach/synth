// SPDX-License-Identifier: Apache-2.0

//! Support parts that ended up too far from the pad they serve.
//!
//! The review ([`crate::describe_placement`]) lists them as advice for the
//! layout it was given. This module is for the caller that produces the layout
//! a board is built from: it measures that layout, turns the advice into the
//! `near:` hints it names, and reports what is still too far.

use std::collections::BTreeSet;
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};

use synth_geometry::{Point, Rect, Rotation, mm_to_nm};
use synth_ir::{Board, ComponentId, PinId};

use crate::{
    ComponentPlacement, Placement, apply_rotation, build_pad_offset_lookup, courtyard_sizes,
    dense_ring_mm, far_support_parts, is_dense_part, is_hard_hinted, is_passive, is_support_part,
    keepout_overlaps, labels_without_room, passive_edge_margin_mm, resolve_near_target,
    sidecar_courtyard_rect, spacing_gap_mm, support_part_limit_mm, total_hpwl_nm,
};

/// The diagnostic code for an exported support part beyond its limit.
pub const FAR_SUPPORT_PART_CODE: &str = "W-SYNTH-PLACE-008";

/// How far a layout's support parts are past their limits.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SupportReach {
    /// Support parts beyond the limit for their role.
    pub too_far: usize,
    /// The sum of how far each of them is beyond it, in millimetres.
    pub excess_mm: f64,
}

/// Measure every recognized support part of `placement` against its limit.
#[must_use]
pub fn support_reach(board: &Board, placement: &Placement) -> SupportReach {
    far_support_parts(board, placement)
        .iter()
        .fold(SupportReach::default(), |reach, far| SupportReach {
            too_far: reach.too_far + 1,
            excess_mm: reach.excess_mm + far.mm - far.limit_mm,
        })
}

/// Room the seating pass leaves between two courtyards, in mm, when the author
/// set no spacing: the gap the default rules keep.
const SEAT_GAP_MM: f64 = 0.5;

/// Grid the seating pass looks for slots on.
const SEAT_PITCH_NM: i64 = 500_000;

/// Times the pass goes over the parts still beyond their limit. A move can
/// free the slot another part needed, so one time is not enough.
const SEAT_ROUNDS: usize = 3;

/// Free slots one part is offered, nearest its pin first.
const SEAT_MAX_SLOTS: usize = 400;

/// Slots one part may have judged before the pass goes on to the next part.
const SEAT_MAX_TRIES: usize = 24;

/// What a millimetre of net half-perimeter counts for against a millimetre
/// past a limit: enough to stop a displaced part from being parked anywhere,
/// too little to keep a capacitor away from its pin.
const WIRE_WEIGHT: f64 = 0.1;

/// A recognized support part and the anchor pad it belongs beside.
pub(crate) struct Seat {
    pub(crate) part: ComponentId,
    pub(crate) anchor: ComponentId,
    pub(crate) anchor_pin: PinId,
    pub(crate) role: synth_ir::MemberRole,
    pub(crate) anchor_pad: (i64, i64),
    pub(crate) own_pad: (i64, i64),
    pub(crate) limit_mm: f64,
}

/// Move support parts that are beyond their limit to the nearest free slot
/// beside the pin they serve, on a finished layout.
///
/// The rules that group parts and pack the outline run after the solver and
/// do not know which capacitor serves which pin, so this has to come last. A
/// slot another small part holds is taken when that part can be seated
/// elsewhere at a lower total cost. Only small parts without a fixed place
/// move, and the ring round a many-pin part stays free for its pin escape.
/// The outline does not change. `is_sound(before, after)` is the caller's own
/// check, and a move it refuses is not made.
pub fn seat_support_parts(
    board: &Board,
    placement: &mut Placement,
    is_sound: impl Fn(&Placement, &Placement) -> bool,
) {
    let seats = support_seats(board);
    for _ in 0..SEAT_ROUNDS {
        let mut tried: BTreeSet<ComponentId> = BTreeSet::new();
        let mut moved = false;
        while let Some(seat) = seats
            .iter()
            .filter(|seat| !tried.contains(&seat.part) && is_movable(board, &seats, seat.part))
            .filter(|seat| excess_mm(seat, placement) > 0.0)
            .max_by(|a, b| {
                excess_mm(a, placement)
                    .total_cmp(&excess_mm(b, placement))
                    .then_with(|| b.part.cmp(&a.part))
            })
        {
            tried.insert(seat.part);
            if let Some(better) = reseat(board, placement, &seats, seat, &is_sound) {
                *placement = better;
                moved = true;
            }
        }
        if !moved {
            return;
        }
    }
}

/// Every support part the cluster pass recognizes, with the pad it serves.
///
/// The pass binds a part to one anchor by its nets, but a rail is shared: the
/// capacitor beside a USB connector and the one at the regulator's input are
/// on the same two nets. A hard `near:` hint is the author saying which one it
/// is, so it overrides the recognized anchor when the two parts share a net.
pub(crate) fn support_seats(board: &Board) -> Vec<Seat> {
    let pads = build_pad_offset_lookup(board);
    let pad = |id, pin: PinId| pads.lookup(id, pin.0 as usize).unwrap_or((0, 0));
    let mut seats = Vec::new();
    let mut pinned_by_hint = std::collections::BTreeSet::new();
    for cluster in synth_ir::recognize_clusters(board) {
        for member in &cluster.members {
            if !is_support_part(board, member.component) {
                continue;
            }
            let hinted = hinted_pin(board, member.component, cluster.anchor);
            if hinted.is_some() {
                pinned_by_hint.insert(member.component);
            }
            let (anchor, anchor_pin, own_pin) = hinted.unwrap_or((
                cluster.anchor,
                member.binding.anchor_pin,
                member.binding.member_pin,
            ));
            seats.push(Seat {
                part: member.component,
                anchor,
                anchor_pin,
                role: member.role,
                anchor_pad: pad(anchor, anchor_pin),
                own_pad: pad(member.component, own_pin),
                limit_mm: support_part_limit_mm(member.role, is_dense_part(board, anchor)),
            });
        }
    }
    spread_decoupling(board, &mut seats, &pinned_by_hint, &pad);
    seats
}

/// Deal the decoupling caps an anchor's rail shares out over that rail's
/// supply pins, one cap per pin before any pin gets a second.
///
/// The cluster binds every cap on a rail to the same anchor pin, so on an MCU
/// with several supply pins seven caps crowd one pin and the others get none
/// (Astra's reviewer called the multirail board's U6.24, 10.5 mm from its
/// nearest cap, blocking). Caps go out in refdes order to pins in pin order:
/// deterministic. A cap a hard `near:` hint seats keeps the pin it names, and
/// bulk and rail caps keep the binding they had.
fn spread_decoupling(
    board: &Board,
    seats: &mut [Seat],
    pinned_by_hint: &std::collections::BTreeSet<ComponentId>,
    pad: &dyn Fn(ComponentId, PinId) -> (i64, i64),
) {
    if std::env::var("SYNTH_EXP_SPREAD_CAPS").is_ok_and(|v| v == "0") {
        return;
    }
    let net_of = |component: ComponentId, pin: PinId| {
        board.nets.iter().position(|net| {
            net.endpoints
                .iter()
                .any(|e| e.component == component && e.pin == pin)
        })
    };
    let mut groups: std::collections::BTreeMap<(ComponentId, usize), Vec<usize>> =
        std::collections::BTreeMap::new();
    for (i, seat) in seats.iter().enumerate() {
        if seat.role != synth_ir::MemberRole::DecouplingCap || pinned_by_hint.contains(&seat.part) {
            continue;
        }
        if let Some(net) = net_of(seat.anchor, seat.anchor_pin) {
            groups.entry((seat.anchor, net)).or_default().push(i);
        }
    }
    for ((anchor, net), mut members) in groups {
        let mut pins: Vec<PinId> = board.nets[net]
            .endpoints
            .iter()
            .filter(|e| e.component == anchor)
            .map(|e| e.pin)
            .collect();
        pins.sort_by_key(|pin| pin.0);
        pins.dedup();
        if pins.len() < 2 || members.len() < 2 {
            continue;
        }
        let refdes = |i: &usize| {
            board
                .component(seats[*i].part)
                .map_or_default(|c| c.refdes.clone())
        };
        members.sort_by_key(refdes);
        for (k, i) in members.into_iter().enumerate() {
            let pin = pins[k % pins.len()];
            seats[i].anchor_pin = pin;
            seats[i].anchor_pad = pad(anchor, pin);
        }
    }
}

/// The anchor, its pin and the part's own pin a hard `near:` hint names, or
/// `None` when the hint adds nothing to the recognized binding: there is none,
/// it names `recognized` without a pin, or the two parts share no net.
fn hinted_pin(
    board: &Board,
    part: ComponentId,
    recognized: ComponentId,
) -> Option<(ComponentId, PinId, PinId)> {
    let component = board.component(part)?;
    if !is_hard_hinted(component) {
        return None;
    }
    let near = component.placement_hint.as_ref()?.near.as_deref()?;
    let (anchor, pin) = resolve_near_target(board, near)?;
    if anchor == part || (anchor == recognized && pin.is_none()) {
        return None;
    }
    // A part with two nets in common with its anchor (a capacitor across the
    // anchor's supply) serves the one with fewer pins, which is never ground.
    board
        .nets
        .iter()
        .filter_map(|net| {
            let own = net.endpoints.iter().find(|e| e.component == part)?.pin;
            let there = net
                .endpoints
                .iter()
                .find(|e| e.component == anchor && pin.is_none_or(|pin| pin == e.pin))?
                .pin;
            Some((net.endpoints.len(), (anchor, there, own)))
        })
        .min_by_key(|(pins, _)| *pins)
        .map(|(_, binding)| binding)
}

fn placed(placement: &Placement, id: ComponentId) -> Option<&ComponentPlacement> {
    placement.components.iter().find(|placed| placed.id == id)
}

/// The anchor pad a seat belongs beside.
pub(crate) fn target(seat: &Seat, placement: &Placement) -> Option<Point> {
    Some(apply_rotation(
        *placed(placement, seat.anchor)?,
        seat.anchor_pad,
    ))
}

pub(crate) fn distance_mm(a: Point, b: Point) -> f64 {
    synth_geometry::nm_to_mm(a.x_nm - b.x_nm).hypot(synth_geometry::nm_to_mm(a.y_nm - b.y_nm))
}

/// How far a seat is past its limit, or 0.
fn excess_mm(seat: &Seat, placement: &Placement) -> f64 {
    match (target(seat, placement), placed(placement, seat.part)) {
        (Some(pad), Some(part)) => (distance_mm(part.center, pad) - seat.limit_mm).max(0.0),
        _ => 0.0,
    }
}

fn cost(board: &Board, placement: &Placement, seats: &[Seat]) -> f64 {
    seats
        .iter()
        .map(|seat| excess_mm(seat, placement))
        .sum::<f64>()
        + synth_geometry::nm_to_mm(total_hpwl_nm(board, placement)) * WIRE_WEIGHT
}

/// Whether the seating pass may move a part: a small one the author did not
/// pin to a place. A hard `near:` hint is not a place. Moving the part toward
/// the anchor it names is what the hint asks for, so it only has to be a part
/// with a seat there.
fn is_movable(board: &Board, seats: &[Seat], id: ComponentId) -> bool {
    let Some(component) = board.component(id) else {
        return false;
    };
    let follows_its_hint = || {
        let hint = component.placement_hint.as_ref();
        hint.is_some_and(|hint| {
            hint.region.is_none()
                && hint.edge.is_none()
                && hint
                    .near
                    .as_deref()
                    .and_then(|near| resolve_near_target(board, near))
                    .is_some_and(|(anchor, _)| {
                        seats
                            .iter()
                            .any(|seat| seat.part == id && seat.anchor == anchor)
                    })
        })
    };
    is_passive(component)
        && component
            .part
            .as_ref()
            .is_some_and(|part| part.pins.len() < 4)
        && (!is_hard_hinted(component) || follows_its_hint())
}

/// `placement` with `seat`'s part nearer its pin, or `None` when no slot that
/// lowers the total cost is sound.
fn reseat(
    board: &Board,
    placement: &Placement,
    seats: &[Seat],
    seat: &Seat,
    is_sound: &impl Fn(&Placement, &Placement) -> bool,
) -> Option<Placement> {
    let pad = target(seat, placement)?;
    let current = *placed(placement, seat.part)?;
    let before = cost(board, placement, seats);
    let reach = distance_mm(current.center, pad);
    let room = Room::new(board, placement);
    let mut options: Vec<(f64, Placement)> = Vec::new();
    for slot in slots(seat.part, current, seat.own_pad, pad, reach) {
        if options.len() >= SEAT_MAX_SLOTS {
            break;
        }
        let Some(holders) = room.holders(board, &slot) else {
            continue;
        };
        if holders.len() > 1 || holders.iter().any(|&id| !is_movable(board, seats, id)) {
            continue;
        }
        let mut trial = placement.clone();
        put(&mut trial, slot);
        if let Some(&holder) = holders.first()
            && !settle(board, &mut trial, seats, holder)
        {
            continue;
        }
        let after = cost(board, &trial, seats);
        if after + 0.1 < before {
            options.push((after, trial));
        }
    }
    options.sort_by(|a, b| a.0.total_cmp(&b.0));
    let hits = keepout_overlaps(board, placement);
    let labels = labels_without_room(board, placement, &courtyard_sizes(board, placement));
    let judged = judged_gates(board, placement);
    options
        .into_iter()
        .map(|(_, trial)| trial)
        .filter(|trial| keepout_overlaps(board, trial) <= hits)
        .filter(|trial| labels_without_room(board, trial, &courtyard_sizes(board, trial)) <= labels)
        .take(SEAT_MAX_TRIES)
        .find(|trial| {
            crate::default_rules::gates_not_worse(&judged, &judged_gates(board, trial))
                && is_sound(placement, trial)
        })
}

/// The judge's report without the gap it wants between groups. That gap keeps
/// the board readable; a capacitor away from its pin does not work, so the
/// part gap [`Room::holders`] keeps is enough here.
fn judged_gates(board: &Board, placement: &Placement) -> crate::PlacementJudgement {
    let mut report = crate::judge(board, placement);
    report.metrics.retain(|metric| metric.key != "group_gap");
    report
}

/// Seat a displaced part again: beside its own pin when it has one, else as
/// near as possible to where it was.
fn settle(board: &Board, trial: &mut Placement, seats: &[Seat], id: ComponentId) -> bool {
    let Some(current) = placed(trial, id).copied() else {
        return false;
    };
    let seat = seats.iter().find(|seat| seat.part == id);
    let pad = seat
        .and_then(|seat| target(seat, trial))
        .unwrap_or(current.center);
    let own_pad = seat.map_or((0, 0), |seat| seat.own_pad);
    let reach = seat.map_or(8.0, |seat| seat.limit_mm + 2.0);
    let room = Room::new(board, trial);
    let slot = slots(id, current, own_pad, pad, reach)
        .into_iter()
        .find(|slot| {
            room.holders(board, slot)
                .is_some_and(|holders| holders.is_empty())
        });
    let Some(slot) = slot else { return false };
    put(trial, slot);
    true
}

fn put(placement: &mut Placement, slot: ComponentPlacement) {
    if let Some(part) = placement.components.iter_mut().find(|p| p.id == slot.id) {
        *part = slot;
    }
}

/// Every grid slot nearer `pad` than `reach_mm`, nearest first, each in the
/// four rotations with the one that brings the part's own pad nearest first.
fn slots(
    id: ComponentId,
    current: ComponentPlacement,
    own_pad: (i64, i64),
    pad: Point,
    reach_mm: f64,
) -> Vec<ComponentPlacement> {
    let steps = mm_to_nm(reach_mm) / SEAT_PITCH_NM;
    let snap = |nm: i64| nm / SEAT_PITCH_NM * SEAT_PITCH_NM;
    let mut slots = Vec::new();
    for dx in -steps..=steps {
        for dy in -steps..=steps {
            let center = Point::new(
                snap(pad.x_nm) + dx * SEAT_PITCH_NM,
                snap(pad.y_nm) + dy * SEAT_PITCH_NM,
            );
            let mm = distance_mm(center, pad);
            if mm >= reach_mm {
                continue;
            }
            for rotation in [
                Rotation::Zero,
                Rotation::Ninety,
                Rotation::OneEighty,
                Rotation::TwoSeventy,
            ] {
                let slot = ComponentPlacement {
                    id,
                    center,
                    rotation,
                    layer: current.layer,
                };
                slots.push((mm, distance_mm(apply_rotation(slot, own_pad), pad), slot));
            }
        }
    }
    slots.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    slots.into_iter().map(|(_, _, slot)| slot).collect()
}

/// The room a layout's parts take, measured once for all the slots of a search.
struct Room {
    /// Where a small part's courtyard may be: the outline less its rim.
    inside: Rect,
    /// Each part, its courtyard, and the gap a small part keeps from it.
    parts: Vec<(ComponentId, Rect, i64)>,
}

impl Room {
    fn new(board: &Board, placement: &Placement) -> Self {
        let gap = mm_to_nm(spacing_gap_mm(board).unwrap_or(SEAT_GAP_MM));
        let ring = mm_to_nm(dense_ring_mm(board)) / 2;
        let rim = mm_to_nm(passive_edge_margin_mm(board));
        let Rect { min, max } = placement.board_outline;
        Self {
            inside: Rect {
                min: Point::new(min.x_nm + rim, min.y_nm + rim),
                max: Point::new(max.x_nm - rim, max.y_nm - rim),
            },
            parts: placement
                .components
                .iter()
                .filter_map(|other| {
                    let rect = sidecar_courtyard_rect(board, board.component(other.id)?, other);
                    let keep = if is_dense_part(board, other.id) {
                        ring.max(gap)
                    } else {
                        gap
                    };
                    Some((other.id, rect, keep))
                })
                .collect(),
        }
    }

    /// The parts whose room `slot` takes, or `None` when it is off the board.
    fn holders(&self, board: &Board, slot: &ComponentPlacement) -> Option<Vec<ComponentId>> {
        let rect = sidecar_courtyard_rect(board, board.component(slot.id)?, slot);
        if rect.min.x_nm < self.inside.min.x_nm
            || rect.min.y_nm < self.inside.min.y_nm
            || rect.max.x_nm > self.inside.max.x_nm
            || rect.max.y_nm > self.inside.max.y_nm
        {
            return None;
        }
        Some(
            self.parts
                .iter()
                .filter(|(id, other, keep)| {
                    *id != slot.id
                        && rect.min.x_nm < other.max.x_nm + keep
                        && other.min.x_nm < rect.max.x_nm + keep
                        && rect.min.y_nm < other.max.y_nm + keep
                        && other.min.y_nm < rect.max.y_nm + keep
                })
                .map(|(id, _, _)| *id)
                .collect(),
        )
    }
}

/// A `W-SYNTH-PLACE-008` warning naming every support part of `placement` that
/// is beyond the limit for its role, worst first, or `None` when all are near
/// enough. `file` is the location's file.
#[must_use]
pub fn far_support_part_diagnostic(
    board: &Board,
    placement: &Placement,
    file: &str,
) -> Option<Diagnostic> {
    let mut far = far_support_parts(board, placement);
    if far.is_empty() {
        return None;
    }
    far.sort_by(|a, b| (b.mm - b.limit_mm).total_cmp(&(a.mm - a.limit_mm)));
    let parts = far
        .iter()
        .map(|far| {
            format!(
                "`{}` is {:.1} mm from `{}.{}` (limit {:.1} mm)",
                far.refdes, far.mm, far.anchor, far.pin_name, far.limit_mm
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Some(
        DiagnosticBuilder::new(
            FAR_SUPPORT_PART_CODE,
            Severity::Warning,
            "support part too far from the pin it serves",
        )
        .location(Location::from_span(file.to_string(), board.source_span))
        .message(format!(
            "{} support part(s) on the exported board are farther from the pin they serve than \
             their job allows: {parts}",
            far.len(),
        ))
        .expected("every capacitor, pull-up and filter part beside the pin it serves")
        .found(format!("{} support part(s) too far", far.len()))
        .explanation_url(format!("synth.docs/diagnostics/{FAR_SUPPORT_PART_CODE}"))
        .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_geometry::Layer;

    fn board(source: &str) -> Board {
        let file = "support_parts.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        let ast = parse.ast.as_ref().expect("parse");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
        synth_ir::lower(ast, &registry, &file).board.expect("board")
    }

    /// A header feeding a regulator, with one capacitor across its input. The
    /// header and the regulator are on the same two nets as the capacitor.
    fn supply(hint: &str) -> Board {
        board(&format!(
            r#"board "b" {{
  layers 2
  component J1: connector "header_1x2"
  component U1: regulator "ap7361c_33e"
  component C1: capacitor "c_generic_0603" value "1uF" {hint}
  connect J1.p1 -> U1.vin
  connect J1.p2 -> U1.gnd
  connect U1.vin -> C1.p1
  connect U1.gnd -> C1.p2
}}"#
        ))
    }

    fn at(board: &Board, outline: (f64, f64), spots: &[(&str, f64, f64)]) -> Placement {
        let point = |x, y| Point::new(mm_to_nm(x), mm_to_nm(y));
        Placement {
            components: spots
                .iter()
                .map(|&(refdes, x, y)| ComponentPlacement {
                    id: id(board, refdes),
                    center: point(x, y),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                })
                .collect(),
            board_outline: Rect::new(point(0.0, 0.0), point(outline.0, outline.1)),
        }
    }

    fn id(board: &Board, refdes: &str) -> ComponentId {
        let mut parts = board.components.iter();
        parts.find(|c| c.refdes == refdes).expect("part").id
    }

    const SPREAD: [(&str, f64, f64); 3] =
        [("J1", 3.0, 20.0), ("U1", 25.0, 20.0), ("C1", 55.0, 35.0)];

    #[test]
    fn a_far_capacitor_is_seated_beside_its_pin_and_nothing_else_moves() {
        let board = supply("");
        let before = at(&board, (60.0, 40.0), &SPREAD);
        assert_eq!(support_reach(&board, &before).too_far, 1);
        let mut after = before.clone();
        seat_support_parts(&board, &mut after, |_, _| true);
        assert_eq!(support_reach(&board, &after), SupportReach::default());
        assert_eq!(after.board_outline, before.board_outline);
        assert_eq!(after.components[..2], before.components[..2]);
        assert!(far_support_part_diagnostic(&board, &after, "b").is_none());
    }

    #[test]
    fn a_hard_near_hint_says_which_part_on_the_rail_a_capacitor_serves() {
        for (hint, anchor) in [
            (r#"{ placement_hint { near: "U1" priority: hard } }"#, "U1"),
            (r#"{ placement_hint { near: "J1" priority: hard } }"#, "J1"),
        ] {
            let board = supply(hint);
            let mut placement = at(&board, (60.0, 40.0), &SPREAD);
            let warning = far_support_part_diagnostic(&board, &placement, "b").expect("too far");
            assert_eq!(warning.severity, Severity::Warning);
            let message = warning.message.expect("message");
            assert!(message.contains(&format!("from `{anchor}.")), "{message}");
            // The hint names a part, not a place, so it does not hold C1 here.
            seat_support_parts(&board, &mut placement, |_, _| true);
            assert_eq!(support_reach(&board, &placement).too_far, 0, "{anchor}");
        }
    }

    #[test]
    fn a_capacitor_with_a_fixed_place_or_a_refused_move_stays() {
        let pinned = supply("{ placement_hint { region: bottom_right priority: hard } }");
        let mut placement = at(&pinned, (60.0, 40.0), &SPREAD);
        let before = placement.clone();
        seat_support_parts(&pinned, &mut placement, |_, _| true);
        assert_eq!(placement, before);

        seat_support_parts(&supply(""), &mut placement, |_, _| false);
        assert_eq!(placement, before);
    }
}
