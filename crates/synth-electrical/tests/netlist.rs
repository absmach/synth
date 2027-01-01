// SPDX-License-Identifier: Apache-2.0

//! The netlist checks, each with a passing and a failing or unknown case.

mod common;

use common::*;
use synth_electrical::{Category, Evidence, State};

/// J1 brings in 5 V; U1, an LDO, makes 3.3 V for an LED and a bleeder.
fn led_board() -> synth_ir::Board {
    board(
        &[
            ("J1", header(), None, &[]),
            ("U1", ldo(), None, &[]),
            (
                "C1",
                cap(),
                Some("10uF"),
                &[("Voltage", "10V"), ("Dielectric", "X5R")],
            ),
            ("C2", cap(), Some("10uF"), &[]),
            ("R1", res(), Some("330"), &[("Power", "0.1W")]),
            ("D1", led(), None, &[]),
            ("R2", res(), Some("1k"), &[("Power", "1/50W")]),
        ],
        &[
            (
                "GND",
                None,
                &["J1.p2", "U1.gnd", "C1.p2", "C2.p2", "D1.cathode", "R2.p2"],
            ),
            ("+5V", Some(5.0), &["J1.p1", "U1.vin", "C2.p1"]),
            ("+3V3", Some(3.3), &["U1.vout", "C1.p1", "R1.p1", "R2.p1"]),
            ("LED_A", None, &["R1.p2", "D1.anode"]),
        ],
    )
}

#[test]
fn the_power_budget_sums_every_part_when_every_part_is_known() {
    let budget = analyse(&led_board()).power_budget;
    let led = (3.3 - 2.0) / 330.0;
    let bleed = 3.3 / 1000.0;
    let expected =
        led * led * 330.0 + 2.0 * led + bleed * bleed * 1000.0 + (5.0 - 3.3) * (led + bleed);
    assert!(budget.missing.is_empty(), "{:?}", budget.missing);
    assert!(close(budget.total_w.unwrap(), expected));
    assert_eq!(budget.total_w, Some(budget.known_w));
    let rail = budget.rails.iter().find(|r| r.net == "+3V3").unwrap();
    assert!(close(rail.current_a.unwrap(), led + bleed));
    // The LDO draws from 5 V what it gives at 3.3 V.
    let input = budget.rails.iter().find(|r| r.net == "+5V").unwrap();
    assert!(close(input.current_a.unwrap(), led + bleed));
    let mut refs: Vec<_> = budget.parts.iter().map(|p| p.refdes.as_str()).collect();
    refs.sort_unstable();
    assert_eq!(refs, ["D1", "R1", "R2", "U1"]);
}

#[test]
fn a_linear_regulators_heat_and_load_are_judged_against_registry_limits() {
    let checks = analyse(&led_board()).checks;
    let load = (3.3 - 2.0) / 330.0 + 3.3 / 1000.0;

    let heat = find(&checks, "Regulator heat", "U1").unwrap();
    assert_eq!(
        (heat.state, heat.category, heat.evidence),
        (State::Pass, Category::Derating, Evidence::Rule)
    );
    assert_eq!(heat.unit.as_deref(), Some("W"));
    assert!(close(heat.value.unwrap(), 1.7 * load));
    assert_eq!(heat.limit, Some(1.2));
    assert!(close(heat.margin.unwrap(), 1.2 - 1.7 * load));
    assert!(heat.source.rule.contains("(Vin - Vout) x Iload"));
    let sheet = heat.source.datasheet.as_ref().unwrap();
    assert_eq!(
        (
            sheet.part.as_str(),
            sheet.field.as_str(),
            sheet.value.as_str()
        ),
        ("AMS1117-3.3", "max_power_mw", "1200 mW")
    );
    assert_eq!(
        sheet.url.as_deref(),
        Some("https://example.test/ams1117.pdf")
    );
    assert!(
        heat.assumptions
            .iter()
            .any(|a| a.contains("no junction limit is in the registry"))
    );
    assert_eq!(heat.inputs["vin_v"], 5.0);

    let current = find(&checks, "Regulator load current", "U1").unwrap();
    assert_eq!((current.state, current.limit), (State::Pass, Some(0.64)));
    assert!(current.source.rule.contains("80 %"));
    assert_eq!(current.source.datasheet.as_ref().unwrap().value, "800 mA");

    let input = find(&checks, "Regulator input voltage", "U1").unwrap();
    assert_eq!(
        (input.state, input.value, input.limit, input.margin),
        (State::Pass, Some(5.0), Some(15.0), Some(10.0))
    );
}

#[test]
fn a_regulator_fed_outside_its_input_range_fails() {
    let too_low = board(
        &[("U1", ldo(), None, &[])],
        &[
            ("GND", None, &["U1.gnd"]),
            ("VIN", Some(3.3), &["U1.vin"]),
            ("+3V3", Some(3.3), &["U1.vout"]),
        ],
    );
    let check = find(&analyse(&too_low).checks, "Regulator input voltage", "U1")
        .cloned()
        .unwrap();
    assert_eq!((check.state, check.limit), (State::Fail, Some(3.5)));
    assert!(check.margin.unwrap() < 0.0);

    let too_high = board(
        &[("U1", ldo(), None, &[])],
        &[
            ("GND", None, &["U1.gnd"]),
            ("VIN", Some(24.0), &["U1.vin"]),
            ("+3V3", Some(3.3), &["U1.vout"]),
        ],
    );
    let check = find(&analyse(&too_high).checks, "Regulator input voltage", "U1")
        .cloned()
        .unwrap();
    assert_eq!((check.state, check.margin), (State::Fail, Some(-9.0)));

    let open = board(
        &[("U1", ldo(), None, &[])],
        &[
            ("GND", None, &["U1.gnd"]),
            ("VIN", None, &["U1.vin"]),
            ("+3V3", Some(3.3), &["U1.vout"]),
        ],
    );
    let check = find(&analyse(&open).checks, "Regulator input voltage", "U1")
        .cloned()
        .unwrap();
    assert_eq!(check.state, State::Unknown);
    assert!(check.missing[0].contains("declare the voltage of VIN"));
}

#[test]
fn an_overloaded_regulator_fails_its_load_check() {
    let hungry = serde_json::json!({
        "id": "mcu_z", "kind": "mcu", "mpn": "MCU-Z",
        "operating_conditions": {"max_current_ma": 700.0},
        "pins": pins(&[("vdd", "power_input"), ("gnd", "power_input")])
    });
    let b = board(
        &[("U1", ldo(), None, &[]), ("U2", hungry, None, &[])],
        &[
            ("GND", None, &["U1.gnd", "U2.gnd"]),
            ("+5V", Some(5.0), &["U1.vin"]),
            ("+3V3", Some(3.3), &["U1.vout", "U2.vdd"]),
        ],
    );
    let checks = analyse(&b).checks;
    let current = find(&checks, "Regulator load current", "U1").unwrap();
    assert_eq!(
        (current.state, current.value, current.limit),
        (State::Fail, Some(0.7), Some(0.64))
    );
    assert!(close(current.margin.unwrap(), -0.06));
    // 1.7 V x 0.7 A = 1.19 W: inside 1.2 W, with almost no margin.
    let heat = find(&checks, "Regulator heat", "U1").unwrap();
    assert_eq!(heat.state, State::Pass);
    assert!(close(heat.margin.unwrap(), 0.01));
}

#[test]
fn ceramic_capacitors_are_judged_against_a_stated_rating_and_unknown_without() {
    let checks = analyse(&led_board()).checks;
    let c1 = find(&checks, "Ceramic capacitor voltage", "C1").unwrap();
    assert_eq!(
        (c1.state, c1.value, c1.limit, c1.margin),
        (State::Pass, Some(3.3), Some(5.0), Some(1.7))
    );
    assert!(c1.assumptions.iter().any(|a| a.contains("voltage \"10V\"")));
    assert!(c1.source.rule.contains("50 %"));

    // A generic part's 50 V is the family's, not the chosen part's.
    let c2 = find(&checks, "Ceramic capacitor voltage", "C2").unwrap();
    assert_eq!(
        (c2.state, c2.value, c2.limit),
        (State::Unknown, Some(5.0), None)
    );
    assert!(c2.detail.contains("voltage rating is not stated"));
    assert!(c2.missing[0].contains("voltage \"10V\""));

    let bias = checks
        .iter()
        .find(|c| c.title == "Ceramic capacitor DC bias")
        .unwrap();
    assert_eq!(
        (bias.state, bias.subject.components.clone()),
        (State::Unknown, vec!["C1".to_string(), "C2".to_string()])
    );
    assert!(bias.detail.contains("No DC-bias curve"));
}

#[test]
fn a_class_i_ceramic_is_derated_at_80_percent_and_one_over_its_limit_fails() {
    let b = board(
        &[
            (
                "C1",
                cap(),
                Some("100pF"),
                &[("Voltage", "6.3V"), ("Dielectric", "C0G")],
            ),
            ("C2", cap(), Some("1uF 6.3V"), &[]),
        ],
        &[
            ("GND", Some(0.0), &["C1.p2", "C2.p2"]),
            ("+5V", Some(5.0), &["C1.p1", "C2.p1"]),
        ],
    );
    let checks = analyse(&b).checks;
    let c1 = find(&checks, "Ceramic capacitor voltage", "C1").unwrap();
    assert_eq!(c1.state, State::Pass);
    assert!(close(c1.limit.unwrap(), 5.04));
    let c2 = find(&checks, "Ceramic capacitor voltage", "C2").unwrap();
    assert_eq!((c2.state, c2.value), (State::Fail, Some(5.0)));
    // Class I does not lose capacitance with bias.
    let bias = checks
        .iter()
        .find(|c| c.title == "Ceramic capacitor DC bias")
        .unwrap();
    assert_eq!(bias.subject.components, ["C2"]);
}

#[test]
fn resistor_power_is_v2_over_r_or_i2_r_against_half_its_rating() {
    let b = board(
        &[
            ("R1", res(), Some("330"), &[("Power", "0.1W")]),
            ("D1", led(), None, &[]),
            ("R2", res(), Some("1k"), &[("Power", "1/50W")]),
            ("R3", res(), Some("10k"), &[]),
            ("R4", res(), Some("10k"), &[]),
            ("R5", res(), Some("a lot"), &[]),
        ],
        &[
            ("GND", Some(0.0), &["D1.cathode", "R2.p2", "R4.p2", "R5.p2"]),
            ("+3V3", Some(3.3), &["R1.p1", "R2.p1", "R3.p1", "R5.p1"]),
            ("LED_A", None, &["R1.p2", "D1.anode"]),
            ("DIV", None, &["R3.p2", "R4.p1"]),
        ],
    );
    let checks = analyse(&b).checks;
    let r1 = find(&checks, "Resistor power", "R1").unwrap();
    assert_eq!(
        (r1.state, r1.limit, r1.unit.as_deref()),
        (State::Pass, Some(0.05), Some("W"))
    );
    assert!(close(
        r1.value.unwrap(),
        ((3.3 - 2.0) / 330.0f64).powi(2) * 330.0
    ));
    assert!(
        r1.assumptions
            .iter()
            .any(|a| a.contains("D1 (forward voltage 2 V, from the registry)"))
    );

    let r2 = find(&checks, "Resistor power", "R2").unwrap();
    assert_eq!((r2.state, r2.limit), (State::Fail, Some(0.01)));
    assert!(close(r2.value.unwrap(), 3.3 * 3.3 / 1000.0));
    assert!(r2.margin.unwrap() < 0.0);

    // A divider between declared voltages is computed: I = 3.3 V / 20 kohm.
    let r3 = find(&checks, "Resistor power", "R3").unwrap();
    let amps = 3.3 / 20_000.0;
    assert!(close(r3.value.unwrap(), amps * amps * 10_000.0));
    assert_eq!(r3.state, State::Unknown, "no power rating is stated");
    assert!(r3.assumptions[0].contains("R4 in series between +3V3 and GND"));

    let open = checks
        .iter()
        .find(|c| c.id == "design:resistor-power:not-computable")
        .unwrap();
    assert_eq!(
        (open.state, open.subject.components.join(", ")),
        (State::Unknown, "R5".to_string())
    );
    assert!(
        open.detail
            .contains("its value \"a lot\" is not a resistance")
    );
}

#[test]
fn a_divider_loaded_by_more_than_an_input_is_not_computed() {
    let b = board(
        &[
            ("R3", res(), Some("10k"), &[]),
            ("R4", res(), Some("10k"), &[]),
            ("D1", led(), None, &[]),
        ],
        &[
            ("GND", Some(0.0), &["R4.p2", "D1.cathode"]),
            ("+3V3", Some(3.3), &["R3.p1"]),
            ("DIV", None, &["R3.p2", "R4.p1", "D1.anode"]),
        ],
    );
    let checks = analyse(&b).checks;
    let open = checks
        .iter()
        .find(|c| c.id == "design:resistor-power:not-computable")
        .unwrap();
    assert_eq!(open.subject.components, ["R3", "R4"]);
    assert!(open.detail.contains("DIV, which has no declared voltage"));
}

#[test]
fn a_tvs_behind_a_fuse_and_a_series_diode_is_for_a_person_to_judge() {
    let b = board(
        &[
            ("J1", header(), None, &[]),
            ("F1", fuse(), None, &[]),
            ("D2", schottky(), None, &[]),
            ("D1", tvs(), None, &[]),
            ("U2", mcu(), None, &[]),
        ],
        &[
            ("GND", Some(0.0), &["J1.p2", "D1.anode", "U2.gnd"]),
            ("VIN_RAW", None, &["J1.p1", "F1.p1"]),
            ("VIN_F", None, &["F1.p2", "D2.anode"]),
            ("+5V", Some(5.0), &["D2.cathode", "D1.cathode", "U2.vdd"]),
        ],
    );
    let esd = find(&analyse(&b).checks, "ESD protection", "J1")
        .cloned()
        .unwrap();
    assert_eq!(esd.state, State::Unknown);
    assert!(
        esd.detail.contains("VIN_RAW (D1 behind F1 and D2)"),
        "{}",
        esd.detail
    );
    assert!(esd.detail.contains("carry the strike"));
    assert!(esd.missing[0].starts_with("judge it"));
}

#[test]
fn a_tvs_behind_the_fuse_and_a_p_channel_mosfet_pass() {
    let b = board(
        &[
            ("J1", header(), None, &[]),
            ("F1", fuse(), None, &[]),
            ("D1", tvs(), None, &[]),
            ("Q1", pfet(), None, &[]),
            ("U2", mcu(), None, &[]),
            ("C1", cap(), Some("100nF"), &[]),
        ],
        &[
            (
                "GND",
                None,
                &["J1.p2", "D1.anode", "Q1.g", "U2.gnd", "C1.p2"],
            ),
            ("VIN_RAW", None, &["J1.p1", "F1.p1"]),
            ("VIN_F", None, &["F1.p2", "D1.cathode", "Q1.d"]),
            ("+5V", Some(5.0), &["Q1.s", "U2.vdd", "C1.p1"]),
        ],
    );
    let analysis = analyse(&b);
    let esd = find(&analysis.checks, "ESD protection", "J1").unwrap();
    assert_eq!(
        (esd.state, esd.category, esd.value),
        (State::Pass, Category::Signal, Some(0.0))
    );
    assert!(esd.detail.contains("VIN_RAW (D1 behind F1)"));
    assert!(
        esd.source
            .standard
            .as_deref()
            .unwrap()
            .contains("IEC 61000-4-2")
    );

    let polarity = find(&analysis.checks, "Reverse-polarity protection", "J1").unwrap();
    assert_eq!(
        (polarity.state, polarity.category),
        (State::Pass, Category::Power)
    );
    assert!(
        polarity
            .detail
            .contains("Q1 (p_mosfet_si2301, a P-channel MOSFET)")
    );

    let decoupling = find(&analysis.checks, "Decoupling", "U2").unwrap();
    assert_eq!(decoupling.state, State::Pass);
    assert!(decoupling.detail.contains("vdd: C1"));

    // The MCU's draw is not in the registry: no total, and it says so.
    let budget = &analysis.power_budget;
    assert_eq!(budget.total_w, None);
    assert!(budget.missing.iter().any(|m| {
        m.contains("U2 (MCU-X): its supply current (max_current_ma) is not in the registry")
    }));
    let rail = budget.rails.iter().find(|r| r.net == "+5V").unwrap();
    assert_eq!(rail.current_a, None);
    assert!(!rail.missing.is_empty());
}

#[test]
fn an_unprotected_input_an_undecoupled_ic_and_a_switching_regulator() {
    let b = board(
        &[
            ("J1", header(), None, &[]),
            ("U2", mcu(), None, &[]),
            ("U3", buck(), None, &[]),
            ("L1", inductor(), Some("10uH"), &[]),
            ("J2", header(), None, &[]),
        ],
        &[
            ("GND", None, &["J1.p2", "U2.gnd", "U3.gnd", "J2.p2"]),
            ("+12V", Some(12.0), &["J1.p1", "U3.in"]),
            ("SW", None, &["U3.sw", "L1.p1"]),
            ("+3V3", Some(3.3), &["L1.p2", "U2.vdd", "J2.p1"]),
        ],
    );
    let analysis = analyse(&b);
    let checks = &analysis.checks;
    let esd = find(checks, "ESD protection", "J1").unwrap();
    assert_eq!((esd.state, esd.value), (State::Fail, Some(1.0)));
    assert!(esd.detail.contains("+12V on J1 has no TVS or ESD part"));

    let polarity = find(checks, "Reverse-polarity protection", "J1").unwrap();
    assert_eq!(polarity.state, State::Fail);
    assert!(polarity.detail.contains("brings in +12V"));
    // J2 is on a rail the board drives through the buck's inductor.
    assert!(find(checks, "Reverse-polarity protection", "J2").is_none());

    let decoupling = find(checks, "Decoupling", "U2").unwrap();
    assert_eq!(decoupling.state, State::Fail);
    assert!(
        decoupling
            .detail
            .contains("vdd (+3V3) on U2 has too few capacitors")
    );

    let heat = find(checks, "Regulator heat", "U3").unwrap();
    assert_eq!((heat.state, heat.value), (State::Unknown, None));
    assert!(heat.detail.contains("efficiency"));
    assert!(!heat.missing.is_empty());
    assert_eq!(
        find(checks, "Regulator load current", "U3").unwrap().state,
        State::Unknown
    );

    assert_eq!(analysis.power_budget.total_w, None);
    assert!(
        analysis
            .power_budget
            .missing
            .iter()
            .any(|m| m.contains("U3 (BUCK-X): a switching regulator's heat needs its efficiency"))
    );
}

#[test]
fn a_required_decoupling_distance_is_checked_on_the_placed_board_and_unknown_before() {
    let mut ldo = ldo();
    ldo["required_decoupling"] =
        serde_json::json!([{"net": "vin", "value": "10uf", "count": 1, "max_distance_mm": 5.0}]);
    let b = board(
        &[
            ("U1", ldo, None, &[]),
            ("C1", cap(), Some("10uF"), &[]),
            ("C2", cap(), Some("100nF"), &[]),
        ],
        &[
            ("GND", Some(0.0), &["U1.gnd", "C1.p2", "C2.p2"]),
            ("+5V", Some(5.0), &["U1.vin", "C1.p1", "C2.p1"]),
            ("+3V3", Some(3.3), &["U1.vout"]),
        ],
    );
    let unplaced = find(&analyse(&b).checks, "Decoupling", "U1")
        .cloned()
        .unwrap();
    assert_eq!(unplaced.state, State::Unknown);
    assert!(unplaced.detail.contains("within 5 mm"));
    assert!(
        unplaced
            .source
            .datasheet
            .as_ref()
            .unwrap()
            .value
            .contains("vin: 1 x 10uf")
    );

    let near = analyse_placed(&b, &[("U1", 0.0, 0.0), ("C1", 3.0, 0.0), ("C2", 1.0, 0.0)]);
    assert_eq!(
        find(&near.checks, "Decoupling", "U1").unwrap().state,
        State::Pass
    );
    // C2 is near, but smaller than the registry asks.
    let far = analyse_placed(&b, &[("U1", 0.0, 0.0), ("C1", 30.0, 0.0), ("C2", 1.0, 0.0)]);
    assert_eq!(
        find(&far.checks, "Decoupling", "U1").unwrap().state,
        State::Fail
    );
}

#[test]
fn a_ground_with_no_voltage_is_ground_by_its_name_or_its_ground_domain() {
    let mut json = netlist(
        &[
            ("U1", mcu_drawing(), None, &[]),
            ("C1", cap(), Some("100nF"), &[]),
            ("C2", cap(), Some("100nF"), &[]),
            ("R1", res(), Some("1k"), &[("Power", "0.1W")]),
            ("R2", res(), Some("1k"), &[("Power", "0.1W")]),
        ],
        &[
            ("AGND", None, &["U1.gnd", "C1.p2", "R1.p2"]),
            ("RET", None, &["C2.p2", "R2.p2"]),
            (
                "+3V3",
                Some(3.3),
                &[
                    "U1.vdd", "U1.vdda", "U1.en", "C1.p1", "C2.p1", "R1.p1", "R2.p1",
                ],
            ),
        ],
    );
    json["ground_domains"] =
        serde_json::json!([{"net": "RET", "source_span": {"byte_start": 0, "byte_end": 0}}]);
    let b: synth_ir::Board = serde_json::from_value(json).unwrap();
    let analysis = analyse(&b);
    assert_eq!(
        find(&analysis.checks, "Decoupling", "U1").unwrap().state,
        State::Pass
    );
    let r2 = find(&analysis.checks, "Resistor power", "R2").unwrap();
    assert_eq!(r2.state, State::Pass);
    assert!(close(r2.value.unwrap(), 3.3 * 3.3 / 1000.0));
    assert!(analysis.power_budget.missing.is_empty());
    // Two resistors to ground and the MCU's 20 mA, counted once for its pins.
    let rail = analysis
        .power_budget
        .rails
        .iter()
        .find(|r| r.net == "+3V3")
        .unwrap();
    assert!(close(rail.current_a.unwrap(), 2.0 * 3.3 / 1000.0 + 0.02));
}

#[test]
fn a_pull_down_to_ground_does_not_borrow_the_tvs_on_another_net() {
    let b = board(
        &[
            ("J1", usb_c(), None, &[]),
            ("R1", res(), Some("5.1k"), &[]),
            ("D1", tvs(), None, &[]),
        ],
        &[
            ("GND", None, &["J1.gnd", "R1.p2", "D1.anode"]),
            ("VBUS", Some(5.0), &["J1.vbus", "D1.cathode"]),
            ("CC1", None, &["J1.cc", "R1.p1"]),
        ],
    );
    let esd = find(&analyse(&b).checks, "ESD protection", "J1")
        .cloned()
        .unwrap();
    assert_eq!(esd.state, State::Fail);
    assert!(esd.detail.contains("CC1 on J1 has no TVS or ESD part"));
    assert!(esd.detail.contains("Protected: VBUS (D1)"));
}

#[test]
fn a_tvs_on_the_far_side_of_a_series_diode_is_for_a_person_to_judge() {
    let b = board(
        &[
            ("J1", header(), None, &[]),
            ("D2", schottky(), None, &[]),
            ("D1", tvs(), None, &[]),
            ("C1", cap(), Some("10uF"), &[]),
        ],
        &[
            ("GND", None, &["J1.p2", "D1.anode", "C1.p2"]),
            ("VIN_RAW", None, &["J1.p1", "D2.anode"]),
            ("VIN", Some(5.0), &["D2.cathode", "D1.cathode", "C1.p1"]),
        ],
    );
    let checks = analyse(&b).checks;
    let esd = find(&checks, "ESD protection", "J1").unwrap();
    assert_eq!(esd.state, State::Unknown);
    assert!(esd.detail.contains("VIN_RAW (D1 behind D2)"));
    assert_eq!(
        find(&checks, "Reverse-polarity protection", "J1")
            .unwrap()
            .state,
        State::Pass
    );
}

#[test]
fn each_supply_net_on_a_connector_is_judged_on_its_own_for_reverse_polarity() {
    let b = board(
        &[
            ("J1", usb_c(), None, &[]),
            ("D2", schottky(), None, &[]),
            ("U1", ldo(), None, &[]),
            ("C1", cap(), Some("10uF"), &[]),
        ],
        &[
            ("GND", None, &["J1.gnd", "U1.gnd", "C1.p2"]),
            ("VIN_A", None, &["J1.vbus", "D2.anode"]),
            ("+5V", Some(5.0), &["D2.cathode", "C1.p1"]),
            ("+12V", Some(12.0), &["J1.cc", "U1.vin"]),
            ("+3V3", Some(3.3), &["U1.vout"]),
        ],
    );
    let polarity = find(&analyse(&b).checks, "Reverse-polarity protection", "J1")
        .cloned()
        .unwrap();
    assert_eq!((polarity.state, polarity.value), (State::Fail, Some(1.0)));
    assert!(
        polarity
            .detail
            .contains("brings in +12V with no series diode")
    );
    assert!(polarity.detail.contains("VIN_A, protected by D2"));
}

#[test]
fn a_part_on_a_rail_and_behind_its_ferrite_is_counted_once() {
    let b = board(
        &[
            ("U1", mcu_drawing(), None, &[]),
            ("FB1", inductor(), Some("600R"), &[]),
        ],
        &[
            ("GND", None, &["U1.gnd"]),
            ("+3V3", Some(3.3), &["U1.en", "U1.vdd", "FB1.p1"]),
            ("+3V3A", None, &["FB1.p2", "U1.vdda"]),
        ],
    );
    let budget = analyse(&b).power_budget;
    let rail = budget.rails.iter().find(|r| r.net == "+3V3").unwrap();
    assert!((rail.current_a.unwrap() - 0.02).abs() < 1e-9);
    assert_eq!(budget.parts.len(), 1);
    assert!((budget.parts[0].power_w - 3.3 * 0.02).abs() < 1e-9);
}

#[test]
fn only_fields_the_registry_has_are_read_and_a_missing_one_is_named() {
    let mut mcu = mcu();
    mcu["operating_conditions"] = serde_json::json!({"supply_current_ma": 5.0});
    let mut r = res();
    r["mpn"] = serde_json::json!("RC0603");
    r["description"] = serde_json::json!("0603 resistor");
    r["operating_conditions"] = serde_json::json!({"rated_power_mw": 100.0});
    let b = board(
        &[
            ("U2", mcu, None, &[]),
            ("R1", r, Some("1k"), &[]),
            ("U1", ldo(), None, &[]),
            ("C1", cap(), Some("10uF"), &[]),
        ],
        &[
            ("GND", None, &["U2.gnd", "R1.p2", "U1.gnd", "C1.p2"]),
            ("+5V", Some(5.0), &["U1.vin", "C1.p1"]),
            ("+3V3", Some(3.3), &["U1.vout", "U2.vdd", "R1.p1"]),
        ],
    );
    let analysis = analyse(&b);
    assert!(analysis.power_budget.missing.iter().any(|m| {
        m.contains("U2 (MCU-X): its supply current (max_current_ma) is not in the registry")
    }));
    let r1 = find(&analysis.checks, "Resistor power", "R1").unwrap();
    assert_eq!(r1.state, State::Unknown);
    assert!(
        r1.detail
            .contains("a resistor's rating is not in the registry")
    );
    assert!(r1.missing[0].contains("power_rating"));
    let heat = find(&analysis.checks, "Regulator heat", "U1").unwrap();
    assert_eq!(heat.state, State::Unknown);
    assert!(heat.missing.iter().any(|m| m.contains("U2 (MCU-X)")));
}

#[test]
fn a_resistor_on_a_net_with_no_declared_voltage_is_not_a_crash() {
    let b = board(
        &[
            ("FB1", inductor(), Some("600R"), &[]),
            ("R1", res(), Some("1k"), &[]),
        ],
        &[
            ("GND", None, &["R1.p2"]),
            ("+5V", Some(5.0), &["FB1.p1"]),
            ("X", None, &["FB1.p2", "R1.p1"]),
        ],
    );
    let budget = analyse(&b).power_budget;
    let rail = budget.rails.iter().find(|r| r.net == "+5V").unwrap();
    assert_eq!(rail.current_a, None);
    assert!(rail.missing[0].contains("R1: it is on X, which has no declared voltage"));
}

#[test]
fn a_design_without_a_ground_leaves_decoupling_unknown() {
    let b = board(
        &[("U2", mcu(), None, &[]), ("C1", cap(), Some("100nF"), &[])],
        &[
            ("RET", None, &["C1.p2"]),
            ("+3V3", Some(3.3), &["U2.vdd", "C1.p1"]),
            ("X", None, &["U2.pa0"]),
        ],
    );
    // The MCU's `gnd` pin is unconnected and no net is a ground.
    let d = find(&analyse(&b).checks, "Decoupling", "U2")
        .cloned()
        .unwrap();
    assert_eq!(d.state, State::Unknown);
    assert!(!d.missing.is_empty());
}

#[test]
fn every_unknown_says_what_is_missing_and_every_result_names_its_rule() {
    for b in [led_board()] {
        for check in analyse(&b).checks {
            assert!(!check.source.rule.is_empty(), "{}", check.id);
            if check.state == State::Unknown {
                assert!(
                    !check.missing.is_empty(),
                    "{} has no missing data",
                    check.id
                );
            }
            if check.state != State::Unknown {
                assert!(
                    check.value.is_some() && check.limit.is_some(),
                    "{}",
                    check.id
                );
            }
        }
    }
}

#[test]
fn a_zero_ohm_link_passes_on_what_is_behind_it_like_a_ferrite() {
    let b = board(
        &[
            ("U1", mcu_drawing(), None, &[]),
            ("R9", res(), Some("0R"), &[]),
        ],
        &[
            ("GND", None, &["U1.gnd"]),
            ("+3V3", Some(3.3), &["U1.en", "U1.vdd", "R9.p1"]),
            ("+3V3A", None, &["R9.p2", "U1.vdda"]),
        ],
    );
    let analysis = analyse(&b);
    let budget = &analysis.power_budget;
    assert!(budget.missing.is_empty(), "{:?}", budget.missing);
    let rail = budget.rails.iter().find(|r| r.net == "+3V3").unwrap();
    assert!((rail.current_a.unwrap() - 0.02).abs() < 1e-9);
    // The link dissipates nothing and is not a resistor to rate.
    assert!(find(&analysis.checks, "Resistor power", "R9").is_none());
    assert!(!analysis.checks.iter().any(|c| c.detail.contains("R9")));
}

#[test]
fn a_part_whose_max_current_reads_as_a_supply_says_why_it_was_not_used() {
    let mut chip = mcu_drawing();
    chip["pins"] = pins(&[
        ("vdd", "power_input"),
        ("vreg", "power_output"),
        ("gnd", "power_input"),
    ]);
    let b = board(
        &[("U1", chip, None, &[])],
        &[
            ("GND", None, &["U1.gnd"]),
            ("+3V3", Some(3.3), &["U1.vdd"]),
            ("VCORE", None, &["U1.vreg"]),
        ],
    );
    let missing = analyse(&b).power_budget.missing;
    assert!(
        missing.iter().any(|m| m.contains("U1 (MCU-Y)")
            && m.contains("read as the current it supplies")
            && m.contains("power_budget = false")),
        "{missing:?}"
    );
    assert!(
        !missing.iter().any(|m| m.contains("is not in the registry")),
        "{missing:?}"
    );

    // With power_budget = false it is a draw again.
    let mut chip = mcu_drawing();
    chip["pins"] = pins(&[
        ("vdd", "power_input"),
        ("vreg", "power_output"),
        ("gnd", "power_input"),
    ]);
    chip["operating_conditions"]["power_budget"] = serde_json::json!(false);
    let b = board(
        &[("U1", chip, None, &[])],
        &[
            ("GND", None, &["U1.gnd"]),
            ("+3V3", Some(3.3), &["U1.vdd"]),
            ("VCORE", None, &["U1.vreg"]),
        ],
    );
    let budget = analyse(&b).power_budget;
    let rail = budget.rails.iter().find(|r| r.net == "+3V3").unwrap();
    assert!((rail.current_a.unwrap() - 0.02).abs() < 1e-9, "{budget:?}");
}
