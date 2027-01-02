// SPDX-License-Identifier: Apache-2.0

//! The flags of one net on two pins that face each other.
//!
//! Each flag hangs off a stub straight out of its pin and runs away from it.
//! Pins that face each other across less than two flag lengths put their flags
//! box over box, and the net's name cannot be read. One flag has to move off
//! its pin's row.

use std::collections::HashMap;

use synth_ir::{Board, Component, ComponentId, Net, NetEndpoint, NetId, PinId};
use synth_layout::route::{net_label_plan, pin_terminal_xy};
use synth_layout::{ComponentPlacement, LabelSpot, Layout, default_placer, layout_with_overrides};
use synth_registry::{ElectricalType, Lifecycle, Part, PartId, Pin, PinNumber};

/// Flag box in mm: 1.12 per character plus 2.9, and 2.65 tall.
const FLAG_CHAR_MM: f64 = 1.12;
const FLAG_PAD_MM: f64 = 2.9;
const FLAG_H_MM: f64 = 2.65;
/// Boxes that overlap by less than this only touch.
const TOUCH_MM: f64 = 0.2;
const NET: &str = "RS485_A_BUS";

fn pin(name: &str) -> Pin {
    Pin {
        name: name.to_string(),
        number: PinNumber(name.to_string()),
        electrical_type: ElectricalType::Passive,
        capabilities: Vec::new(),
        required: false,
        footprint_only: false,
        internal_pull: None,
        joins: None,
        unit: None,
        voltage_max_v: None,
        voltage_min_v: None,
        voltage_nominal_v: None,
        drive: None,
        gate: None,
        pwm: None,
    }
}

fn part(kind: &str, pins: &[&str]) -> Part {
    Part {
        id: PartId(kind.to_string()),
        kind: kind.to_string(),
        description: None,
        version: 0,
        lifecycle: Lifecycle::Active,
        signed_by: Vec::new(),
        substitutes: Vec::new(),
        mpn: None,
        lcsc_pn: None,
        provenance: None,
        pins: pins.iter().map(|name| pin(name)).collect(),
        required_decoupling: Vec::new(),
        kicad_symbol: None,
        kicad_footprint: None,
        footprint_dimensions: None,
        operating_conditions: None,
        spice: None,
    }
}

fn component(id: u32, refdes: &str, p: Part) -> Component {
    Component {
        id: ComponentId(id),
        refdes: refdes.to_string(),
        kind: p.kind.clone(),
        part: Some(p),
        value: None,
        dnp: false,
        properties: std::collections::BTreeMap::new(),
        placement_hint: None,
        escape: None,
        group: None,
        sheet: None,
        source_span: synth_diagnostics::Span::new(0, 0),
    }
}

/// R1, a three-pin connector J1 and a second connector J2 on one net, which
/// three endpoints get a flag each.
fn board() -> Board {
    let endpoint = |component: u32, pin: u32| NetEndpoint {
        component: ComponentId(component),
        pin: PinId(pin),
        source_span: synth_diagnostics::Span::new(0, 0),
    };
    Board {
        outline: None,
        required_processes: std::collections::BTreeSet::new(),
        requirements: None,
        schematic_overflow: None,
        placement_spacing_nm: None,
        minimum: synth_ir::DesignMinimum::default(),
        limits: synth_ir::DesignLimits::default(),
        manufacturer_defs: Vec::new(),
        areas: Vec::new(),
        signal_layers: Vec::new(),
        schematic_paper: None,
        groups: Vec::new(),
        legends: false,
        labels: true,
        name: "head_on".to_string(),
        layers: 2,
        manufacturer: None,
        revision: None,
        company: None,
        waivers: Vec::new(),
        claims: Vec::new(),
        components: vec![
            component(0, "R1", part("resistor", &["p1", "p2"])),
            component(1, "J1", part("connector", &["p1", "p2", "p3"])),
            component(2, "J2", part("connector", &["p1", "p2"])),
        ],
        nets: vec![
            Net {
                id: NetId(0),
                name: NET.to_string(),
                auto_named: false,
                endpoints: vec![endpoint(0, 1), endpoint(1, 0), endpoint(2, 0)],
                netclass: None,
                voltage: None,
            },
            // On J1's next pin, so a rise off pin 1 has a neighbour to run into.
            Net {
                id: NetId(1),
                name: "RS485_B_BUS".to_string(),
                auto_named: false,
                endpoints: vec![endpoint(0, 0), endpoint(1, 1), endpoint(2, 1)],
                netclass: None,
                voltage: None,
            },
        ],
        diff_pairs: Vec::new(),
        notes: vec![],
        keepouts: Vec::new(),
        no_connects: Vec::new(),
        ground_domains: Vec::new(),
        pours: Vec::new(),
        stackup: None,
        netclasses: vec![],
        buses: vec![],
        modules: vec![],
        variants: vec![],
        source_span: synth_diagnostics::Span::new(0, 0),
    }
}

fn tip(board: &Board, layout: &Layout, component: u32, pin: u32) -> (f64, f64, f64, f64) {
    let placements: HashMap<ComponentId, &ComponentPlacement> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    pin_terminal_xy(board, ComponentId(component), PinId(pin), &placements).expect("pin")
}

fn move_to(layout: &mut Layout, component: u32, x: f64, y: f64) {
    let placement = layout
        .components
        .iter_mut()
        .find(|p| p.id == ComponentId(component))
        .expect("placed");
    placement.center_mm = (x, y);
}

/// R1's pin 2 and J1's pin 1 face each other, 11.43 mm apart on one row, with
/// J2 far away.
fn head_on(board: &Board) -> Layout {
    head_on_apart(board, 11.43)
}

/// [`head_on`] with the two pins `gap` mm apart.
fn head_on_apart(board: &Board, gap: f64) -> Layout {
    layout_with_overrides(board, &default_placer(), &|layout| {
        move_to(layout, 0, 50.0, 50.0);
        move_to(layout, 1, 100.0, 50.0);
        move_to(layout, 2, 50.0, 150.0);
        let (r_x, r_y, ..) = tip(board, layout, 0, 1);
        let (j_x, j_y, ..) = tip(board, layout, 1, 0);
        let (cx, cy) = layout.components[1].center_mm;
        move_to(layout, 1, cx + r_x + gap - j_x, cy + r_y - j_y);
    })
}

type Rect = (f64, f64, f64, f64);

/// What one net label draws: its flag box and the boxes of its wire.
struct Drawn {
    component: ComponentId,
    pin: PinId,
    flag: Rect,
    wire: Vec<Rect>,
}

/// Every net label of `layout` as drawn, with the spot it was given.
#[allow(clippy::cast_precision_loss)] // a net name is a handful of characters
fn drawn(board: &Board, layout: &Layout) -> Vec<Drawn> {
    let placements: HashMap<ComponentId, &ComponentPlacement> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    layout
        .net_labels
        .iter()
        .map(|label| {
            let plan = net_label_plan(board, label.component, label.pin, &placements, label.spot)
                .expect("plan");
            let width = label.label.chars().count() as f64 * FLAG_CHAR_MM + FLAG_PAD_MM;
            let flag = plan.flag_rect(width, FLAG_H_MM);
            let wire = plan
                .wire
                .windows(2)
                .map(|seg| {
                    (
                        seg[0].0.min(seg[1].0),
                        seg[0].1.min(seg[1].1),
                        seg[0].0.max(seg[1].0),
                        seg[0].1.max(seg[1].1),
                    )
                })
                .collect();
            Drawn {
                component: label.component,
                pin: label.pin,
                flag,
                wire,
            }
        })
        .collect()
}

fn overlap(a: Rect, b: Rect, tolerance: f64) -> bool {
    a.2.min(b.2) - a.0.max(b.0) > tolerance && a.3.min(b.3) - a.1.max(b.1) > tolerance
}

/// Whether the boxes share a point, as two wires that meet do.
fn meet(a: Rect, b: Rect) -> bool {
    a.2.min(b.2) >= a.0.max(b.0) && a.3.min(b.3) >= a.1.max(b.1)
}

fn on(labels: &[Drawn], component: u32, pin: u32) -> &Drawn {
    labels
        .iter()
        .find(|l| l.component == ComponentId(component) && l.pin == PinId(pin))
        .expect("label")
}

#[test]
fn flags_of_pins_that_face_each_other_do_not_overlap() {
    let board = board();
    let layout = head_on(&board);
    // The pins face each other, so at their default spots the flags overlap.
    let (r, j) = (tip(&board, &layout, 0, 1), tip(&board, &layout, 1, 0));
    assert!(r.2 > 0.0 && j.2 < 0.0, "pins face {r:?} and {j:?}");
    let mut by_default = layout.clone();
    for label in &mut by_default.net_labels {
        label.spot = LabelSpot::default();
    }
    let at_default = drawn(&board, &by_default);
    assert!(
        overlap(
            on(&at_default, 0, 1).flag,
            on(&at_default, 1, 0).flag,
            TOUCH_MM
        ),
        "the setup is not head-on"
    );
    let placed = drawn(&board, &layout);
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            assert!(
                !overlap(a.flag, b.flag, TOUCH_MM),
                "flags {:?} and {:?} overlap",
                a.flag,
                b.flag
            );
        }
    }
}

/// A vertical pin's flag rises a grid step by default. A negative lift must
/// shorten that rise, down to the pin's own row, so a foreign wire across the
/// default rise can be stepped under instead of through.
#[test]
fn a_negative_lift_shortens_a_vertical_label_rise() {
    let mut board = board();
    // A power input is drawn on the body's top edge, so the pin is vertical.
    board.components[1].part.as_mut().expect("J1 part").pins[0].electrical_type =
        ElectricalType::PowerInput;
    let layout = head_on(&board);
    let placements: HashMap<ComponentId, &ComponentPlacement> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    let (_, pin_y, dx, dy) = tip(&board, &layout, 1, 0);
    assert!(
        dx.abs() < 0.1 && dy.abs() > 0.1,
        "J1 pin 1 must point up or down, got ({dx}, {dy})"
    );
    let plan = |lift| {
        net_label_plan(
            &board,
            ComponentId(1),
            PinId(0),
            &placements,
            LabelSpot {
                lift,
                flipped: false,
                straight: false,
            },
        )
        .expect("plan")
    };
    let default = plan(0);
    let lowered = plan(-2);
    assert_ne!(
        default.anchor.1, lowered.anchor.1,
        "a negative lift must shorten the rise"
    );
    // The rise bottoms out at half a grid step: at zero the stub would run
    // along the pin row, through the part's own neighbouring terminals.
    let rise = (lowered.anchor.1 - pin_y).abs();
    assert!(
        (rise - 1.27).abs() < 1e-9,
        "the shortest rise is half a grid step, got {rise} mm"
    );
    assert_eq!(
        plan(-4).anchor,
        lowered.anchor,
        "a rise below the floor clamps at it"
    );
}

/// No lift may run a vertical pin's stub along the row of the part's own
/// terminals: a neighbour with no stub of its own (an NC pin, a pin served by a
/// power symbol) is not protected by the spot chooser, and KiCad joins a wire
/// that touches a pin.
#[test]
fn no_lift_runs_a_stub_through_a_neighbouring_terminal() {
    let mut board = board();
    board.components[1].part.as_mut().expect("J1 part").pins[0].electrical_type =
        ElectricalType::PowerInput;
    let layout = head_on(&board);
    let placements: HashMap<ComponentId, &ComponentPlacement> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    let neighbours: Vec<(f64, f64)> = [1, 2]
        .into_iter()
        .map(|pin| {
            let (x, y, _, _) = tip(&board, &layout, 1, pin);
            (x, y)
        })
        .collect();
    for lift in [0, 2, -2, 4, -4] {
        let plan = net_label_plan(
            &board,
            ComponentId(1),
            PinId(0),
            &placements,
            LabelSpot {
                lift,
                flipped: false,
                straight: false,
            },
        )
        .expect("plan");
        for seg in plan.wire.windows(2) {
            for &(nx, ny) in &neighbours {
                let (ax, ay, bx, by) = (seg[0].0, seg[0].1, seg[1].0, seg[1].1);
                let (dx, dy) = (bx - ax, by - ay);
                let len_sq = dx * dx + dy * dy;
                let t = if len_sq == 0.0 {
                    0.0
                } else {
                    (((nx - ax) * dx + (ny - ay) * dy) / len_sq).clamp(0.0, 1.0)
                };
                let gap = (nx - (ax + t * dx)).hypot(ny - (ay + t * dy));
                assert!(
                    gap > 0.1,
                    "lift {lift}: the stub touches a neighbouring terminal at ({nx}, {ny}): {:?}",
                    plan.wire
                );
            }
        }
    }
}

/// Wires that meet join their nets in KiCad. A rise off J1's pin 1 ends at the
/// column where pin 2's stub ends.
#[test]
fn no_label_wire_meets_the_wire_of_another_label() {
    let board = board();
    let layout = head_on(&board);
    let placed = drawn(&board, &layout);
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            for (wa, wb) in a
                .wire
                .iter()
                .flat_map(|wa| b.wire.iter().map(move |wb| (wa, wb)))
            {
                assert!(!meet(*wa, *wb), "wires {wa:?} and {wb:?} meet");
            }
        }
    }
}

/// Two nets that carry the same name: the one that loses it gets a suffix.
/// Its spot must be the one it gets when the board already holds the suffixed
/// name, so the flag is placed at the width it is drawn at. Swept over name
/// lengths, since only some put the widened flag in reach of a neighbour.
#[test]
fn spots_are_chosen_for_the_renamed_flags() {
    for (len, gap) in (1..=24).flat_map(|len| (0..40).map(move |g| (len, 4.0 + f64::from(g) * 0.5)))
    {
        let name = "N".repeat(len);
        let mut clashing = board();
        clashing.nets[0].name = name.clone();
        clashing.nets[1].name = name;
        let renamed = head_on_apart(&clashing, gap);
        assert!(
            renamed.net_labels.iter().any(|l| l.label.len() > len),
            "no label was renamed at length {len}"
        );
        let mut settled = clashing.clone();
        for net in &mut settled.nets {
            let label = renamed.net_labels.iter().find(|l| l.net == net.id);
            net.name = label.map_or(net.name.clone(), |l| l.label.clone());
        }
        let expected = head_on_apart(&settled, gap);
        let spots = |layout: &Layout| -> Vec<_> {
            layout
                .net_labels
                .iter()
                .map(|l| (l.net, l.pin, l.spot))
                .collect()
        };
        assert_eq!(spots(&renamed), spots(&expected), "length {len}, gap {gap}");
    }
}

/// A part whose six pins sit in a row on its top edge at the 2.54 mm pitch,
/// each on its own net with a resistor far away, as an MCU's decoupling pins
/// (DEC1..DEC6, DECUSB) do.
fn top_row_board() -> Board {
    let mut board = board();
    let names = ["D1", "D2", "D3", "D4", "D5", "D6"];
    let mut ic = part("ic", &names);
    // A reference pin sits on the top edge, as a power pin does, but leaves
    // its net a signal drawn with labels rather than a rail with symbols.
    for pin in &mut ic.pins {
        pin.electrical_type = ElectricalType::GroundReference;
    }
    let endpoint = |component: u32, pin: u32| NetEndpoint {
        component: ComponentId(component),
        pin: PinId(pin),
        source_span: synth_diagnostics::Span::new(0, 0),
    };
    board.components = vec![component(0, "U1", ic)];
    board.nets = Vec::new();
    for (i, _) in names.iter().enumerate() {
        let id = u32::try_from(i).expect("six pins");
        board.components.push(component(
            id + 1,
            &format!("R{}", id + 1),
            part("resistor", &["p1", "p2"]),
        ));
        board.nets.push(Net {
            id: NetId(id),
            name: format!("NET_DEC{}", id + 1),
            auto_named: false,
            endpoints: vec![endpoint(0, id), endpoint(id + 1, 0)],
            netclass: None,
            voltage: None,
        });
    }
    // D2 and D4 share a net, as the nRF52840's DEC4 and DEC6 do: the second
    // label of a net comes later in the plan than its neighbours' first ones.
    board.nets[1].endpoints.push(endpoint(0, 3));
    board.nets[3]
        .endpoints
        .retain(|e| e.component != ComponentId(0));
    board
}

/// Every label on the row turns sideways at the default spot, across the
/// rises of the next two pins: KiCad would join all six nets. The labels must
/// hang where no wire of one meets a wire of another.
#[test]
fn a_row_of_labelled_pins_on_a_parts_top_edge_keeps_its_nets_apart() {
    let board = top_row_board();
    let layout = layout_with_overrides(&board, &default_placer(), &|layout| {
        move_to(layout, 0, 100.0, 100.0);
        for i in 1..=6 {
            move_to(layout, i, 20.0 * f64::from(i), 200.0);
        }
    });
    let on_row = layout
        .net_labels
        .iter()
        .filter(|l| l.component == ComponentId(0))
        .count();
    assert_eq!(on_row, 6, "every pin on the row carries a label");
    let (_, _, dx, dy) = tip(&board, &layout, 0, 0);
    assert!(
        dx.abs() < 0.1 && dy.abs() > 0.1,
        "the row is on a top or bottom edge"
    );
    let placed = drawn(&board, &layout);
    let net_of = |d: &Drawn| {
        layout
            .net_labels
            .iter()
            .find(|l| l.component == d.component && l.pin == d.pin)
            .map(|l| l.net)
    };
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            if net_of(a) == net_of(b) {
                continue;
            }
            for (wa, wb) in a
                .wire
                .iter()
                .flat_map(|wa| b.wire.iter().map(move |wb| (wa, wb)))
            {
                assert!(!meet(*wa, *wb), "wires {wa:?} and {wb:?} of two nets meet");
            }
        }
    }
}
