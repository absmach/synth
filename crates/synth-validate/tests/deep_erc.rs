// SPDX-License-Identifier: Apache-2.0

//! Phase 6 deeper-ERC tests: the configurable pin-conflict table, the
//! voltage-domain rules, the protection checks, and the naming hygiene
//! rules. Each test drives the real pipeline (parse → lower → run_erc)
//! so registry data is exercised, not stubs.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use synth_diagnostics::{Diagnostic, Severity};
use synth_validate::{ErcConfig, PinConflictTable};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn validate_with(src: &str, config: &ErcConfig) -> Vec<Diagnostic> {
    let registry_dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&registry_dir).expect("registry must load");
    validate_in(src, &registry, config)
}

fn validate_in(
    src: &str,
    registry: &synth_registry::Registry,
    config: &ErcConfig,
) -> Vec<Diagnostic> {
    let filename = "deep_erc.synth".to_string();
    let parse = synth_parser::parse(src, filename.clone());
    let ast = parse.ast.as_ref().expect("source must parse");
    let lowered = synth_ir::lower(ast, registry, &filename);
    let mut all = parse.diagnostics;
    all.extend(lowered.diagnostics);
    if let Some(board) = lowered.board.as_ref() {
        all.extend(synth_validate::run_erc_with_config(
            board, &filename, config,
        ));
    }
    all
}

fn validate(src: &str) -> Vec<Diagnostic> {
    validate_with(src, &ErcConfig::default())
}

fn codes<'a>(diags: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diags.iter().filter(|d| d.code == code).collect()
}

// ---------------------------------------------------------------------------
// E-SYNTH-CONNECT-007 — configurable pin-type conflict table
// ---------------------------------------------------------------------------

const CONFLICT_SRC: &str = r#"board "t" {
  layers 2
  component U1: ic "lm555_timer"
  component C1: capacitor "c_generic_0603"
  connect U1.out -> U1.disch
  connect U1.vcc -> C1.p1
  connect U1.gnd -> C1.p2
  connect U1.trig -> C1.p1
  connect U1.rst -> C1.p1
  connect U1.thr -> C1.p1
  connect U1.ctrl -> C1.p2
}"#;

#[test]
fn pin_conflict_fires_with_default_table() {
    let diags = validate(CONFLICT_SRC);
    let hits = codes(&diags, "E-SYNTH-CONNECT-007");
    assert_eq!(hits.len(), 1, "one finding per net/type-pair: {hits:?}");
    assert_eq!(hits[0].severity, Severity::Warning);
}

#[test]
fn pin_conflict_severity_is_configurable() {
    let mut config = ErcConfig::default();
    config.pin_conflicts.set(
        synth_registry::ElectricalType::OpenDrainLow,
        synth_registry::ElectricalType::Output,
        Severity::Error,
    );
    let diags = validate_with(CONFLICT_SRC, &config);
    let hits = codes(&diags, "E-SYNTH-CONNECT-007");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].severity, Severity::Error, "override applied");
}

#[test]
fn pin_conflict_can_be_silenced() {
    let mut config = ErcConfig::default();
    // Remove the pair from the table entirely.
    config.pin_conflicts.pairs.remove("open_drain_low:output");
    let diags = validate_with(CONFLICT_SRC, &config);
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-007").is_empty(),
        "removed pair must not fire"
    );
}

#[test]
fn dedicated_rule_pairs_are_not_double_reported() {
    // Two push-pull outputs: E-SYNTH-CONNECT-004 owns it, so the table
    // must stay silent even though `output:output` is "error" in it.
    let src = r#"board "t" {
      layers 2
      component U1: ic "sn74hc595_shift"
      component U2: ic "sn74hc595_shift"
      connect U1.qa -> U2.qa
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-007").is_empty(),
        "output/output belongs to CONNECT-004"
    );
}

#[test]
fn shared_bidirectional_bus_is_not_a_pin_conflict() {
    // Two bidirectional pins on one net is the normal I²C case, not a
    // conflict — the table must leave it alone.
    let src = r#"board "t" {
      layers 2
      component U2: mcu "atmega328p"
      component U3: sensor "bmp280_pressure"
      connect U2.pc4_sda -> U3.sda
      connect U2.pc5_scl -> U3.scl
      connect U2.vcc -> U3.vdd
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-007").is_empty(),
        "a bidirectional bus is not a pin-type conflict"
    );
}

// ---------------------------------------------------------------------------
// E-SYNTH-POWER-008/009/010 — voltage domains
// ---------------------------------------------------------------------------

#[test]
fn pullup_above_device_supply_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "ams1117_5v"
      component U3: sensor "bmp280_pressure"
      component R1: resistor "r_generic_0603" value "4.7k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U3.sda -> R1.p1
      connect R1.p2 -> U2.vout
      connect U1.vout -> U3.scl
    }"#;
    let diags = validate(src);
    assert_eq!(codes(&diags, "E-SYNTH-POWER-008").len(), 1);
}

#[test]
fn pullup_to_the_devices_own_rail_is_clean() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U3: sensor "bmp280_pressure"
      component R1: resistor "r_generic_0603" value "4.7k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U3.sda -> R1.p1
      connect R1.p2 -> U1.vout
      connect U1.vout -> U3.scl
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-008").is_empty(),
        "3.3V pull-up on a 3.3V device is fine"
    );
}

/// A part whose sense pin is rated far above its own supply, defined here
/// rather than taken from the registry so the rule is tested on its own.
const HIGH_SIDE_MONITOR: &str = r#"
id = "test_high_side_monitor"
kind = "sensor"
description = "Three-channel high-side monitor: 3.3 V supply, 26 V sense inputs"

[operating_conditions]
min_voltage_v = 2.7
max_voltage_v = 5.5

[[pins]]
name = "vs"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "gnd"
number = "2"
electrical_type = "ground_reference"

[[pins]]
name = "in_p"
number = "3"
electrical_type = "input"
voltage_max_v = 26.0

[[pins]]
name = "in_n"
number = "4"
electrical_type = "input"
voltage_max_v = 26.0
"#;

fn validate_with_monitor(src: &str) -> Vec<Diagnostic> {
    let mut registry =
        synth_registry::load_dir(&workspace_root().join("registry").join("parts")).unwrap();
    let extra =
        synth_registry::load_from_strs(&[("test_high_side_monitor.synth.toml", HIGH_SIDE_MONITOR)])
            .unwrap();
    for (_, part) in extra.iter() {
        registry.insert(part.clone());
    }
    validate_in(src, &registry, &ErcConfig::default())
}

/// A pin that declares what it tolerates outranks its device's supply.
///
/// A high-side current monitor runs from 3.3 V and specifies 26 V common mode
/// on its sense inputs. Comparing the measured rail against the device supply
/// condemns the part for doing its job.
#[test]
fn a_pin_rated_above_its_device_supply_tolerates_the_rail() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "ams1117_5v"
      component U3: sensor "test_high_side_monitor"
      component R1: resistor "r_generic_0603" value "0.01"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vs
      connect U3.gnd -> U1.gnd as "GND"
      // The 5 V rail reaches a sense input through the shunt. The pin is
      // rated to 26 V, so this is the measurement working, not an overstress.
      connect U2.vout -> R1.p1
      connect R1.p1 -> U3.in_p
      connect R1.p2 -> U3.in_n
    }"#;
    let diags = validate_with_monitor(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-008").is_empty(),
        "a 26 V-rated sense pin tolerates a 5 V rail: {:?}",
        codes(&diags, "E-SYNTH-POWER-008")
    );
}

/// And a pin that says nothing still falls back to its device's supply, so
/// the exemption is a statement by the part rather than a hole in the rule.
#[test]
fn a_pin_with_no_rating_still_falls_back_to_the_device_supply() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "ams1117_5v"
      component U3: sensor "bmp280_pressure"
      component R1: resistor "r_generic_0603" value "4.7k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U1.vout -> U3.scl
      connect U3.sda -> R1.p1
      connect R1.p2 -> U2.vout
    }"#;
    let diags = validate(src);
    assert_eq!(codes(&diags, "E-SYNTH-POWER-008").len(), 1);
}

/// A rail-monitoring divider is not a bus pull-up either.
///
/// Reading a 5 V rail on a 3.3 V ADC pin through a divider is the ordinary
/// way to do it, and the top resistor alone looks exactly like a pull-up to a
/// rail above the device's supply. What the pin sees is the divided voltage.
#[test]
fn a_rail_sense_divider_onto_a_lower_voltage_pin_is_clean() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "ams1117_5v"
      component U3: sensor "bmp280_pressure"
      component R1: resistor "r_generic_0603" value "22k"
      component R2: resistor "r_generic_0603" value "10k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U1.vout -> U3.scl
      // 22k/10k from the 5 V rail puts 1.56 V on the pin, not 5 V.
      connect U2.vout -> R1.p1
      connect R1.p2 -> U3.sda
      connect U3.sda -> R2.p1
      connect R2.p2 -> U1.gnd as "GND"
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-008").is_empty(),
        "a 22k/10k divider from 5 V presents 1.56 V, which a 3.3 V part is fine with: {:?}",
        codes(&diags, "E-SYNTH-POWER-008")
    );
}

/// And the rule still bites when the divider really does deliver too much.
/// This is what keeps the exemption from being a hole: the ratio is computed,
/// not waved through because two resistors were found.
#[test]
fn a_divider_that_still_delivers_too_much_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "ams1117_5v"
      component U3: sensor "bmp280_pressure"
      component R1: resistor "r_generic_0603" value "1k"
      component R2: resistor "r_generic_0603" value "100k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U1.vout -> U3.scl
      // 1k/100k from 5 V is 4.95 V at the pin: a divider in name only.
      connect U2.vout -> R1.p1
      connect R1.p2 -> U3.sda
      connect U3.sda -> R2.p1
      connect R2.p2 -> U1.gnd as "GND"
    }"#;
    let diags = validate(src);
    assert_eq!(
        codes(&diags, "E-SYNTH-POWER-008").len(),
        1,
        "4.95 V on a 3.3 V part is still an overstress"
    );
}

/// An adjustable regulator's feedback divider is not a bus pull-up.
///
/// The divider from the output rail down to `fb` is how the part is told what
/// to produce, so the two voltages this rule compares are the divider's own
/// two ends: a 5 V buck with a 1.2 V reference reads as "a 5.0 V pull-up on a
/// 1.2 V device", and the rule condemns the circuit that sets the very rail
/// it is measuring against.
///
/// Reduced from the Class-C multi-rail board, where it was the only error.
/// It needs the whole input chain to fire — a bare buck and divider does not
/// resolve the rail's voltage — which is why the fixture is this long.
#[test]
fn a_regulators_feedback_divider_is_not_a_pullup() {
    let src = r##"board "multirail_compute" {
    layers 4
    manufacturer "jlcpcb"
    netclass "V5" {
      trace_width 0.8mm
      clearance 0.25mm
      plane
    }
    group "POWER IN" color "#c2410c" {
      component J1: connector "jst_ph_2pin" 
      component F1: fuse      "polyfuse"
      component D1: diode     "d_schottky"
      component D2: diode     "tvs_array_5v"
      component C1: capacitor "c_electrolytic_100uf" value "100uF"
      component TP1: testpoint "testpoint_pad_1_5" 
      connect J1.p1 -> D1.anode
      connect D1.cathode -> F1.p1
      connect F1.p2 -> D2.ch1 as "V12"
      connect F1.p2 -> C1.p1
      connect F1.p2 -> TP1.p1
      connect J1.p2 -> D2.gnd as "GND"
      connect J1.p2 -> C1.p2
      connect D2.vcc -> D2.ch1
    }
    group "5V BUCK" color "#b91c1c" {
      component U1: regulator "mp2307_buck" 
      component L1: inductor  "l_generic_1210" value "10uH"
      component C2: capacitor "c_generic_0805" value "22uF"
      component C3: capacitor "c_generic_0805" value "22uF"
      component R1: resistor  "r_generic_0603" value "31.6k"
      component R2: resistor  "r_generic_0603" value "10k"
      component C4: capacitor "c_generic_0603" value "100nF"
      component NTC1: resistor "r_thermistor_ntc_10k" value "10k"
      component TP2: testpoint "testpoint_pad_1_5" 
      connect F1.p2 -> U1.in
      connect F1.p2 -> C2.p1
      connect C2.p2 -> U1.gnd
      connect U1.en -> F1.p2
      connect U1.bs -> C4.p1
      connect C4.p2 -> U1.sw
      connect U1.sw -> L1.p1
      connect L1.p2 -> C3.p1 as "V5" class "V5"
      connect L1.p2 -> R1.p1
      connect R1.p2 -> U1.fb
      connect U1.fb -> R2.p1
      connect R2.p2 -> U1.gnd
      connect C3.p2 -> U1.gnd
      connect L1.p2 -> TP2.p1
      connect U1.ep -> U1.gnd
      connect NTC1.p1 -> L1.p2
      connect NTC1.p2 -> U1.gnd
    }
}"##;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-008").is_empty(),
        "a feedback divider is how an adjustable rail is set, not a pull-up: {:?}",
        codes(&diags, "E-SYNTH-POWER-008")
    );
}

#[test]
fn regulator_input_below_minimum_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component J1: connector "header_1x4"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      power "VIN33" 3.3v
      connect J1.p1 -> U1.vin as "VIN33"
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vin -> C2.p1
      connect U1.gnd -> C2.p2
      connect U1.vout -> C3.p1
      connect U1.gnd -> C3.p2
      connect U1.vout -> C4.p1
      connect U1.gnd -> C4.p2
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-POWER-009");
    assert_eq!(hits.len(), 1);
    let found = hits[0].found.clone().unwrap_or_default();
    assert!(found.contains("3.3"), "must quote the actual rail: {found}");
}

#[test]
fn regulator_input_in_range_is_clean() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component J1: connector "header_1x4"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      power "VIN5" 5v
      connect J1.p1 -> U1.vin as "VIN5"
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vin -> C2.p1
      connect U1.gnd -> C2.p2
      connect U1.vout -> C3.p1
      connect U1.gnd -> C3.p2
      connect U1.vout -> C4.p1
      connect U1.gnd -> C4.p2
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-009").is_empty(),
        "5V is in range"
    );
}

#[test]
fn power_budget_over_limit_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: mcu "atmega328p"
      component U3: mcu "atmega328p"
      component U4: mcu "atmega328p"
      component U5: mcu "atmega328p"
      component U6: mcu "atmega328p"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component J1: connector "header_1x4"
      power "+3V3" 3.3v
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1 as "+3V3"
      connect U1.gnd -> C2.p2
      connect U1.vout -> U2.vcc
      connect U1.vout -> U3.vcc
      connect U1.vout -> U4.vcc
      connect U1.vout -> U5.vcc
      connect U1.vout -> U6.vcc
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-POWER-010");
    assert_eq!(hits.len(), 1);
    let found = hits[0].found.clone().unwrap_or_default();
    assert!(found.contains("1000mA"), "sums the loads: {found}");
}

#[test]
fn power_budget_counts_demand_behind_a_downstream_regulator() {
    // U1 appears to see only U2 on +5V. The 3.3V rail behind U2 draws
    // 1.2A, so both U2 and the upstream 1A regulator are overloaded.
    let src = r#"board "cascade" {
      layers 4
      component J1: connector "header_1x4"
      component U1: regulator "ams1117_5v"
      component U2: regulator "ams1117_3v3"
      component U3: mcu "atmega328p"
      component U4: mcu "atmega328p"
      component U5: mcu "atmega328p"
      component U6: mcu "atmega328p"
      component U7: mcu "atmega328p"
      component U8: mcu "atmega328p"
      power "+5V" 5v
      power "+3V3" 3.3v
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vout -> U2.vin as "+5V"
      connect J1.p2 -> U2.gnd
      connect U2.vout -> U3.vcc as "+3V3"
      connect U2.vout -> U4.vcc
      connect U2.vout -> U5.vcc
      connect U2.vout -> U6.vcc
      connect U2.vout -> U7.vcc
      connect U2.vout -> U8.vcc
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-POWER-010");
    assert_eq!(
        hits.len(),
        2,
        "each overloaded rail should be reported: {hits:?}"
    );
    let findings = hits
        .iter()
        .map(|d| d.found.as_deref().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(
        findings
            .iter()
            .any(|f| f.contains("+3V3") && f.contains("1200mA")),
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.contains("+5V") && f.contains("1200mA")),
        "{findings:?}"
    );
}

#[test]
fn power_good_enable_dependencies_must_not_cycle() {
    let cyclic = r#"board "sequence_cycle" {
      layers 4
      component U1: regulator "lmr33640"
      component U2: regulator "lmr38010"
      connect U1.pg -> U2.en
      connect U2.pg -> U1.en
    }"#;
    let diags = validate(cyclic);
    let cycles = codes(&diags, "E-SYNTH-POWER-019");
    assert_eq!(cycles.len(), 1, "{diags:?}");
    let found = cycles[0].found.as_deref().unwrap_or_default();
    assert!(found.contains("U1") && found.contains("U2"), "{found}");

    let optional_regulator = r#"board "sequence_optional" {
      layers 4
      component U1: regulator "lmr33640"
      component U2: regulator "lmr38010" dnp
      connect U1.pg -> U2.en
      connect U2.pg -> U1.en
    }"#;
    assert!(
        codes(&validate(optional_regulator), "E-SYNTH-POWER-019").is_empty(),
        "a do-not-populate regulator must not participate in the active startup graph"
    );

    let ordered = r#"board "sequence_ordered" {
      layers 4
      component U1: regulator "lmr33640"
      component U2: regulator "lmr38010"
      connect U1.pg -> U2.en
    }"#;
    assert!(
        codes(&validate(ordered), "E-SYNTH-POWER-019").is_empty(),
        "an acyclic dependency is valid"
    );
}

#[test]
fn switching_regulator_budget_is_checked_on_the_rail_after_its_inductor() {
    let mut components = String::new();
    for index in 2..=17 {
        writeln!(components, "component U{index}: mcu \"atmega328p\"")
            .expect("writing to a String succeeds");
        writeln!(components, "connect L1.p2 -> U{index}.vcc as \"+3V3\"")
            .expect("writing to a String succeeds");
    }
    let src = format!(
        r#"board "buck_budget" {{
          layers 4
          component J1: connector "header_1x4"
          component U1: regulator "mp2307_buck"
          component L1: inductor "l_1210_6r8uh"
          power "+5V" 5v
          power "+3V3" 3.3v
          connect J1.p1 -> U1.in as "+5V"
          connect J1.p2 -> U1.gnd
          connect J1.p2 -> U1.ep
          connect U1.sw -> L1.p1
          connect L1.p2 -> U1.fb as "+3V3"
          {components}
        }}"#
    );
    let diags = validate(&src);
    let hits = codes(&diags, "E-SYNTH-POWER-010");
    assert_eq!(hits.len(), 1, "{diags:?}");
    let found = hits[0].found.as_deref().unwrap_or_default();
    assert!(
        found.contains("+3V3") && found.contains("3200mA"),
        "{found}"
    );
}

#[test]
fn a_tvs_clamped_to_a_rail_is_not_counted_as_a_load() {
    // The TVS array records 1000 mA — its surge/clamp rating, not a steady
    // draw. Counting it charges the regulator a full amp for a part that idles
    // at microamps, so a correctly protected board looks over budget and the
    // "fix" would be to drop the protection. Here U2 draws 200 mA and the rail
    // is well inside the 800 mA regulator once the TVS is not a load.
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: mcu "atmega328p"
      component D1: diode "tvs_array_5v"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component J1: connector "header_1x4"
      power "+3V3" 3.3v
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1 as "+3V3"
      connect U1.gnd -> C2.p2
      connect U1.vout -> U2.vcc
      connect U1.vout -> D1.vcc as "+3V3"
      connect U1.gnd -> D1.gnd
    }"#;
    assert!(
        codes(&validate(src), "E-SYNTH-POWER-010").is_empty(),
        "a TVS clamp on the rail is not a steady load"
    );
}

#[test]
fn power_budget_ignores_a_connector_rating_on_the_rail() {
    // `header_1x5` declares a 3 A contact rating. Its VTref pin on the 3.3 V
    // rail is a reference, not a load: the 800 mA regulator feeding a 200 mA
    // MCU is well inside its budget.
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: mcu "atmega328p"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component J1: connector "header_1x4"
      component J2: connector "header_1x5"
      power "+3V3" 3.3v
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1 as "+3V3"
      connect U1.gnd -> C2.p2
      connect U1.vout -> U2.vcc
      connect U1.vout -> J2.p1 as "+3V3"
      connect U1.gnd -> J2.p3
    }"#;
    assert!(
        codes(&validate(src), "E-SYNTH-POWER-010").is_empty(),
        "a connector's contact rating is not a steady load"
    );
}

#[test]
fn power_budget_ignores_zener_clamps_on_the_rail() {
    // Six 3.3 V zener clamps hang from the regulated rail. Their registry
    // `max_current_ma` is a rating; counted as draw they put an 800 mA LDO
    // feeding a 200 mA MCU over budget.
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: mcu "atmega328p"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component J1: connector "header_1x4"
      component DZ1: diode "bzt52c3v3"
      component DZ2: diode "bzt52c3v3"
      component DZ3: diode "bzt52c3v3"
      component DZ4: diode "bzt52c3v3"
      component DZ5: diode "bzt52c3v3"
      component DZ6: diode "bzt52c3v3"
      power "+3V3" 3.3v
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1 as "+3V3"
      connect U1.gnd -> C2.p2
      connect U1.vout -> U2.vcc
      connect U1.vout -> DZ1.cathode
      connect U1.vout -> DZ2.cathode
      connect U1.vout -> DZ3.cathode
      connect U1.vout -> DZ4.cathode
      connect U1.vout -> DZ5.cathode
      connect U1.vout -> DZ6.cathode
      connect U1.gnd -> DZ1.anode
      connect U1.gnd -> DZ2.anode
      connect U1.gnd -> DZ3.anode
      connect U1.gnd -> DZ4.anode
      connect U1.gnd -> DZ5.anode
      connect U1.gnd -> DZ6.anode
    }"#;
    assert!(
        codes(&validate(src), "E-SYNTH-POWER-010").is_empty(),
        "a zener clamp's rating is not a steady load"
    );
}

#[test]
fn power_budget_headroom_is_configurable() {
    // 3 MCUs = 600mA against an 800mA regulator: fine at 0% headroom,
    // over budget at 50% (600 > 800 × 0.5).
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: mcu "atmega328p"
      component U3: mcu "atmega328p"
      component U7: mcu "atmega328p"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component J1: connector "header_1x4"
      power "+3V3" 3.3v
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1 as "+3V3"
      connect U1.gnd -> C2.p2
      connect U1.vout -> U2.vcc
      connect U1.vout -> U3.vcc
      connect U1.vout -> U7.vcc
    }"#;
    assert!(codes(&validate(src), "E-SYNTH-POWER-010").is_empty());
    let strict = ErcConfig::from_toml_str("power_budget_headroom_pct = 50.0\n").unwrap();
    assert_eq!(
        codes(&validate_with(src, &strict), "E-SYNTH-POWER-010").len(),
        1,
        "50% headroom makes a 600mA load over budget"
    );
}

#[test]
fn gpio_driven_led_with_a_resistor_is_not_flagged() {
    // The LED is fed by an MCU pin through a resistor, not by a rail.
    // That is a perfectly ordinary LED driver, so no finding.
    let src = r#"board "t" {
      layers 2
      component U2: mcu "atmega328p"
      component D1: led "led_red_0603"
      component R4: resistor "r_generic_0603" value "330"
      connect U2.pd0_rx -> R4.p1
      connect R4.p2 -> D1.anode
      connect D1.cathode -> U2.gnd
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-LED-001").is_empty(),
        "a resistor-fed LED is not a missing-resistor case"
    );
}

// ---------------------------------------------------------------------------
// E-SYNTH-CONNECT-008/009, E-SYNTH-ESD-001, E-SYNTH-LED-001
// ---------------------------------------------------------------------------

#[test]
fn floating_input_on_a_used_part_flags_only_for_non_required_pins() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "lm555_timer"
      component C1: capacitor "c_generic_0603"
      connect U1.vcc -> C1.p1
      connect U1.gnd -> C1.p2
    }"#;
    let diags = validate(src);
    // lm555 declares vcc/gnd/trig/rst/out/thr/disch required; only `ctrl`
    // is optional, so this rule reports exactly that one and the required
    // pins stay with E-SYNTH-CONNECT-001.
    let hits = codes(&diags, "E-SYNTH-CONNECT-008");
    assert_eq!(
        hits.len(),
        1,
        "only the non-required input floats: {hits:?}"
    );
    let found = hits[0].found.clone().unwrap_or_default();
    assert!(found.contains("ctrl"), "{found}");
    assert!(
        hits[0].suggested_fixes.is_empty(),
        "wiring or declaring an input unused is a design choice, not an auto-fix"
    );
    assert!(
        !codes(&diags, "E-SYNTH-CONNECT-001").is_empty(),
        "required floating pins are E-SYNTH-CONNECT-001's job"
    );
}

#[test]
fn floating_control_pin_on_a_timer_is_reported() {
    // A 555's CTRL pin left open picks up noise on the comparator threshold.
    // A warning until the registry can say which inputs a
    // datasheet allows to float; blocking would leave `no_connect` as the only
    // way out, and it fixes nothing on an input that really floats.
    let src = r#"board "t" {
      layers 2
      component U1: ic "lm555_timer"
      component R1: resistor "r_generic_0603"
      connect U1.gnd -> R1.p1
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-CONNECT-008");
    let found: Vec<String> = hits
        .iter()
        .map(|d| d.found.clone().unwrap_or_default())
        .collect();
    assert!(
        found.iter().any(|f| f.contains("ctrl")),
        "CTRL floats: {found:?}"
    );
    assert!(hits.iter().all(|d| d.severity == Severity::Warning));
    assert!(
        hits.iter().all(|d| d.suggested_fixes.is_empty()),
        "no auto no-connect on a control pin: that would leave it floating"
    );
}

#[test]
fn declared_no_connect_silences_a_floating_enable_pin() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "lm555_timer"
      component R1: resistor "r_generic_0603"
      connect U1.gnd -> R1.p1
      no_connect U1.ctrl
    }"#;
    let diags = validate(src);
    let found: Vec<String> = codes(&diags, "E-SYNTH-CONNECT-008")
        .iter()
        .map(|d| d.found.clone().unwrap_or_default())
        .collect();
    assert!(
        !found.iter().any(|f| f.contains("ctrl")),
        "an intentional no-connect is not a floating input: {found:?}"
    );
}

#[test]
fn dangling_led_anode_is_flagged() {
    // The status LED's resistor sits in GND and its anode is on nothing, so
    // the LED can never light. One connected terminal is a dangling passive.
    let src = r#"board "t" {
      layers 2
      component D1: led "ltst_c190kgkt"
      component U1: ic "lm555_timer"
      connect D1.cathode -> U1.gnd
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-CONNECT-010");
    assert_eq!(hits.len(), 1, "only D1 has a dangling terminal: {hits:?}");
    assert_eq!(hits[0].severity, Severity::Warning);
    let found = hits[0].found.clone().unwrap_or_default();
    assert!(found.contains("D1.anode"), "{found}");
    let expected = hits[0].expected.clone().unwrap_or_default();
    assert!(
        expected.contains("both terminals of D1 to be wired"),
        "the part, not one of its pins, has two terminals: {expected}"
    );
}

#[test]
fn declared_no_connect_does_not_silence_a_dangling_passive() {
    // A spare terminal declared no-connect still leaves a two-terminal part
    // carrying no current: declaring it only records the defect.
    let src = r#"board "t" {
      layers 2
      component D1: led "ltst_c190kgkt"
      component U1: ic "lm555_timer"
      connect D1.cathode -> U1.gnd
      no_connect D1.anode
    }"#;
    let diags = validate(src);
    assert_eq!(
        codes(&diags, "E-SYNTH-CONNECT-010").len(),
        1,
        "a no-connect on the spare terminal is not a wired terminal"
    );
}

#[test]
fn floating_reset_pin_is_left_to_the_reset_rule() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "w5500_ethernet"
      component C1: capacitor "c_generic_0603"
      connect U1.vdd -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.rxn -> U1.rxp as "RX"
      connect U1.xi_clkin -> C1.p1 as "CLK"
      connect U1.intn -> C1.p1 as "INT"
      connect U1.pmode0 -> C1.p1 as "P0"
      connect U1.pmode1 -> C1.p1 as "P1"
      connect U1.pmode2 -> C1.p1 as "P2"
    }"#;
    let diags = validate(src);
    assert_eq!(
        codes(&diags, "E-SYNTH-RESET-001").len(),
        1,
        "the reset rule owns the floating reset pin"
    );
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-008").is_empty(),
        "a reset pin must not be reported twice"
    );
}

#[test]
fn dangling_series_resistor_on_a_signal_net_is_flagged() {
    // The HDMI DDC series resistor pattern: one end on a connector signal,
    // the other on nothing. Only checking parts tied to a rail would miss it.
    let src = r#"board "t" {
      layers 2
      component J1: connector "header_1x2"
      component R1: resistor "r_generic_0603" value "2.2k"
      connect J1.p1 -> R1.p1 as "DDC_SDA"
    }"#;
    let diags = validate(src);
    assert_eq!(
        codes(&diags, "E-SYNTH-CONNECT-010").len(),
        1,
        "a series resistor with one floating end is dangling"
    );
}

#[test]
fn two_terminal_part_with_both_terminals_connected_is_not_dangling() {
    let src = r#"board "t" {
      layers 2
      component D1: led "ltst_c190kgkt"
      component R1: resistor "r_generic_0603"
      connect D1.anode -> R1.p1
      connect D1.cathode -> R1.p2
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-010").is_empty(),
        "a fully wired passive is not dangling"
    );
}

#[test]
fn unconnected_part_is_not_flagged_as_floating_input() {
    // A wholly unused part is E-SYNTH-CONNECT-006's story, not this rule.
    let src = r#"board "t" {
      layers 2
      component U1: ic "lm555_timer"
      component R1: resistor "r_generic_0603"
      connect R1.p1 -> R1.p2
    }"#;
    let diags = validate(src);
    assert!(codes(&diags, "E-SYNTH-CONNECT-008").is_empty());
}

#[test]
fn open_drain_without_pullup_warns() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "lm555_timer"
      component C1: capacitor "c_generic_0603"
      component C2: capacitor "c_generic_0603"
      connect U1.vcc -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.disch -> C2.p1
      connect C2.p2 -> U1.gnd
    }"#;
    let diags = validate(src);
    assert_eq!(codes(&diags, "E-SYNTH-CONNECT-009").len(), 1);
}

#[test]
fn i2c_open_drain_is_left_to_the_i2c_rule() {
    // atecc608's SDA is open-drain with an i2c capability: E-SYNTH-I2C-002
    // owns the pull-up requirement, so this rule must stay silent.
    let src = r#"board "t" {
      layers 2
      component U1: secure_element "atecc608"
      component U2: mcu "rp2350"
      connect U1.sda -> U2.gp0
      connect U1.scl -> U2.gp1
      connect U1.vcc -> U2.gp2
      connect U1.gnd -> U2.gp3
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-009").is_empty(),
        "I2C pull-ups belong to E-SYNTH-I2C-002"
    );
}

#[test]
fn unprotected_usb_signal_warns() {
    let src = r#"board "t" {
      layers 2
      component J1: connector "usb_c_receptacle"
      component R1: resistor "r_generic_0603" value "1k"
      connect J1.dp -> R1.p1
      connect R1.p2 -> J1.gnd
    }"#;
    let diags = validate(src);
    assert!(
        !codes(&diags, "E-SYNTH-ESD-001").is_empty(),
        "usb D+ with no TVS must warn"
    );
}

#[test]
fn plain_header_is_not_treated_as_an_external_dc_input() {
    // A debug header feeding a rail must not demand a protection device.
    let src = r#"board "t" {
      layers 2
      component J1: connector "header_1x4"
      component U1: regulator "ams1117_3v3"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect J1.p1 -> U1.vin
      connect J1.p2 -> U1.gnd
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vin -> C2.p1
      connect U1.gnd -> C2.p2
      connect U1.vout -> C3.p1
      connect U1.gnd -> C3.p2
      connect U1.vout -> C4.p1
      connect U1.gnd -> C4.p2
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-ESD-001").is_empty(),
        "a generic header is not a DC input"
    );
}

#[test]
fn esd_check_can_be_disabled() {
    let src = r#"board "t" {
      layers 2
      component J1: connector "usb_c_receptacle"
      component R1: resistor "r_generic_0603" value "1k"
      connect J1.dp -> R1.p1
      connect R1.p2 -> J1.gnd
    }"#;
    let config = ErcConfig::from_toml_str("require_connector_protection = false\n").unwrap();
    let diags = validate_with(src, &config);
    assert!(codes(&diags, "E-SYNTH-ESD-001").is_empty());
}

// ---------------------------------------------------------------------------
// RS-485 lines: E-SYNTH-ESD-001 and E-SYNTH-RS485-001
// ---------------------------------------------------------------------------

/// A half-duplex RS-485 transceiver with its bus pins tagged. Its
/// description mentions the on-chip ESD rating, as real transceivers do:
/// that is not an external TVS and must not silence the warning.
const RS485_XCVR: &str = r#"id = "rs485_xcvr"
kind = "ic"
version = 0
lifecycle = "active"
description = "Test RS-485 transceiver, 18 kV IEC 61000-4-2 contact ESD"

[[pins]]
name = "a"
number = "1"
electrical_type = "bidirectional"
capabilities = ["rs485_a"]

[[pins]]
name = "b"
number = "2"
electrical_type = "bidirectional"
capabilities = ["rs485_b"]

[[pins]]
name = "gnd"
number = "3"
electrical_type = "ground_reference"
"#;

fn validate_rs485(src: &str) -> Vec<Diagnostic> {
    let mut registry =
        synth_registry::load_dir(&workspace_root().join("registry").join("parts")).unwrap();
    let extra = synth_registry::load_from_strs(&[("rs485_xcvr.synth.toml", RS485_XCVR)]).unwrap();
    for (_, part) in extra.iter() {
        registry.insert(part.clone());
    }
    validate_in(src, &registry, &ErcConfig::default())
}

#[test]
fn an_unprotected_rs485_line_to_a_connector_warns() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "rs485_xcvr"
      component J1: connector "header_1x3"
      connect U1.a -> J1.p1
      connect U1.b -> J1.p2
      connect U1.gnd -> J1.p3
    }"#;
    let diags = validate_rs485(src);
    assert_eq!(
        codes(&diags, "E-SYNTH-ESD-001").len(),
        2,
        "A and B each reach the connector with no TVS: {diags:#?}"
    );
}

#[test]
fn a_tvs_on_each_rs485_line_silences_the_warning() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "rs485_xcvr"
      component J1: connector "header_1x3"
      component D1: diode "d_tvs_5v"
      component D2: diode "d_tvs_5v"
      connect U1.a -> J1.p1
      connect U1.b -> J1.p2
      connect U1.gnd -> J1.p3
      connect U1.a -> D1.anode
      connect U1.b -> D2.anode
      connect D1.cathode -> U1.gnd
      connect D2.cathode -> U1.gnd
    }"#;
    let diags = validate_rs485(src);
    assert!(codes(&diags, "E-SYNTH-ESD-001").is_empty(), "{diags:#?}");
}

#[test]
fn a_termination_resistor_hard_wired_across_a_and_b_warns() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "rs485_xcvr"
      component R1: resistor "r_generic_0603" value "120"
      connect U1.a -> R1.p1
      connect U1.b -> R1.p2
    }"#;
    let diags = validate_rs485(src);
    let found = codes(&diags, "E-SYNTH-RS485-001");
    assert_eq!(found.len(), 1, "{diags:#?}");
    assert_eq!(found[0].severity, Severity::Warning);
}

#[test]
fn a_resistor_from_one_rs485_line_to_ground_is_not_termination() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "rs485_xcvr"
      component R1: resistor "r_generic_0603" value "680"
      connect U1.a -> R1.p1
      connect R1.p2 -> U1.gnd
    }"#;
    let diags = validate_rs485(src);
    assert!(codes(&diags, "E-SYNTH-RS485-001").is_empty(), "{diags:#?}");
}

#[test]
fn a_termination_resistor_behind_a_jumper_does_not_warn() {
    let src = r#"board "t" {
      layers 2
      component U1: ic "rs485_xcvr"
      component R1: resistor "r_generic_0603" value "120"
      component J2: connector "header_1x3"
      connect U1.a -> R1.p1
      connect R1.p2 -> J2.p1
      connect J2.p2 -> U1.b
    }"#;
    let diags = validate_rs485(src);
    assert!(codes(&diags, "E-SYNTH-RS485-001").is_empty(), "{diags:#?}");
}

#[test]
fn led_over_current_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_5v"
      component D1: led "led_red_0603"
      component R1: resistor "r_generic_0603" value "33"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> R1.p2
      connect R1.p1 -> D1.anode
      connect D1.cathode -> U1.gnd
      connect U1.vout -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1
      connect U1.gnd -> C2.p2
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-LED-001");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].severity, Severity::Error);
}

#[test]
fn led_with_a_proper_resistor_is_clean() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_5v"
      component D1: led "led_red_0603"
      component R1: resistor "r_generic_0603" value "220"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> R1.p2
      connect R1.p1 -> D1.anode
      connect D1.cathode -> U1.gnd
      connect U1.vout -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1
      connect U1.gnd -> C2.p2
    }"#;
    // (5 − 1.9) / 220 ≈ 14mA, and 0.04W — inside both budgets.
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-LED-001").is_empty(),
        "14mA through 220Ω is fine"
    );
}

// ---------------------------------------------------------------------------
// E-SYNTH-NAME-007/008/009/010 — naming hygiene
// ---------------------------------------------------------------------------

#[test]
fn case_only_net_collision_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component R1: resistor "r_generic_0603"
      component R2: resistor "r_generic_0603"
      net "SDA" { R1.p1 }
      connect R2.p1 -> R2.p2 as "Sda"
    }"#;
    let diags = validate(src);
    assert_eq!(codes(&diags, "E-SYNTH-NAME-007").len(), 1);
}

#[test]
fn declared_names_that_look_like_the_placeholder_are_still_checked() {
    // `net_7` written by the author is a declared name, not the `net_<n>`
    // lowering gives an unnamed net (absmach/synth#197).
    let collision = r#"board "t" {
      layers 2
      component R1: resistor "r_generic_0603"
      component R2: resistor "r_generic_0603"
      net "net_7" { R1.p1 }
      connect R2.p1 -> R2.p2 as "NET_7"
    }"#;
    assert_eq!(codes(&validate(collision), "E-SYNTH-NAME-007").len(), 1);

    let once = r#"board "t" {
      layers 2
      component R1: resistor "r_generic_0603"
      net "net_7" { R1.p1 }
    }"#;
    assert_eq!(codes(&validate(once), "E-SYNTH-NAME-008").len(), 1);
}

#[test]
fn declared_label_used_once_warns_and_unnamed_net_uses_connect_002() {
    // Declared, one endpoint → NAME-008 (not CONNECT-002).
    let declared = r#"board "t" {
      layers 2
      component R1: resistor "r_generic_0603"
      net "ONLY_ONCE" { R1.p1 }
    }"#;
    let diags = validate(declared);
    assert_eq!(codes(&diags, "E-SYNTH-NAME-008").len(), 1);
    assert!(
        codes(&diags, "E-SYNTH-CONNECT-002").is_empty(),
        "exactly one rule owns the declared-label case"
    );

    // Unnamed, one endpoint → CONNECT-002 (not NAME-008).
    let unnamed = r#"board "t" {
      layers 2
      component R1: resistor "r_generic_0603"
      connect R1.p1 -> R1.p1
    }"#;
    let diags = validate(unnamed);
    assert_eq!(codes(&diags, "E-SYNTH-CONNECT-002").len(), 1);
    assert!(codes(&diags, "E-SYNTH-NAME-008").is_empty());
}

#[test]
fn ground_pin_on_a_rail_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: sensor "bmp280_pressure"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U2.gnd
      connect U1.vout -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vout -> C2.p1
      connect U1.gnd -> C2.p2
      connect U1.vout -> C3.p1
      connect U1.gnd -> C3.p2
      connect U1.vout -> C4.p1
      connect U1.gnd -> C4.p2
    }"#;
    let diags = validate(src);
    assert_eq!(codes(&diags, "E-SYNTH-NAME-009").len(), 1);
}

#[test]
fn ordinary_ground_net_is_not_flagged() {
    // A regulator's `gnd` pin tied to a bypass cap is a normal ground,
    // even though the net has no ground name yet.
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      component C4: capacitor "c_generic_0805" value "10u"
      connect U1.vin -> C1.p1
      connect U1.gnd -> C1.p2
      connect U1.vin -> C2.p1
      connect U1.gnd -> C2.p2
      connect U1.vout -> C3.p1
      connect U1.gnd -> C3.p2
      connect U1.vout -> C4.p1
      connect U1.gnd -> C4.p2
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-NAME-009").is_empty(),
        "an auto-named gnd-to-cap net is an ordinary ground"
    );
}

/// NAME-010 needs a per-unit-power symbol, which the shipped registry
/// does not have yet, so the board is built from a synthetic part.
#[test]
// A long, explicit `Board` fixture: it is almost entirely the literal, and
// adding a field to `Board` pushes it one line past the default threshold.
#[allow(clippy::too_many_lines)]
fn multi_unit_rails_split_is_an_error() {
    use synth_diagnostics::Span;
    use synth_ir::{Board, Component, ComponentId, Net, NetEndpoint, NetId, PinId};
    use synth_registry::{ElectricalType, Lifecycle, Part, PartId, Pin as RegPin, PinNumber};

    fn pin(name: &str, et: ElectricalType, unit: Option<&str>) -> RegPin {
        RegPin {
            name: name.to_string(),
            number: PinNumber(name.to_string()),
            electrical_type: et,
            capabilities: Vec::new(),
            required: false,
            footprint_only: false,
            internal_pull: None,
            joins: None,
            unit: unit.map(str::to_string),
            voltage_max_v: None,
            voltage_min_v: None,
            voltage_nominal_v: None,
            drive: None,
            gate: None,
            pwm: None,
        }
    }

    let part = Part {
        id: PartId("dual_opamp_units".into()),
        kind: "opamp".into(),
        description: None,
        version: 0,
        lifecycle: Lifecycle::Active,
        signed_by: Vec::new(),
        substitutes: Vec::new(),
        mpn: None,
        lcsc_pn: None,
        pins: vec![
            pin("vcc_a", ElectricalType::PowerInput, Some("A")),
            pin("vcc_b", ElectricalType::PowerInput, Some("B")),
            pin("out_a", ElectricalType::Output, Some("A")),
            pin("out_b", ElectricalType::Output, Some("B")),
        ],
        required_decoupling: Vec::new(),
        kicad_symbol: None,
        kicad_footprint: None,
        footprint_dimensions: None,
        operating_conditions: None,
        provenance: None,
        spice: None,
    };
    let board = Board {
        outline: None,
        schematic_overflow: None,
        placement_spacing_nm: None,
        minimum: synth_ir::DesignMinimum::default(),
        limits: synth_ir::DesignLimits::default(),
        manufacturer_defs: Vec::new(),
        areas: Vec::new(),
        schematic_paper: None,
        groups: Vec::new(),
        legends: false,
        labels: true,
        name: "t".into(),
        layers: 2,
        manufacturer: None,
        revision: None,
        company: None,
        waivers: Vec::new(),
        claims: Vec::new(),
        components: vec![Component {
            id: ComponentId(0),
            refdes: "U1".into(),
            kind: "opamp".into(),
            part: Some(part),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        }],
        nets: vec![
            Net {
                id: NetId(0),
                name: "+3V3".into(),
                auto_named: false,
                endpoints: vec![NetEndpoint {
                    component: ComponentId(0),
                    pin: PinId(0),
                    source_span: Span::new(0, 0),
                }],
                netclass: None,
                voltage: None,
            },
            Net {
                id: NetId(1),
                name: "+5V".into(),
                auto_named: false,
                endpoints: vec![NetEndpoint {
                    component: ComponentId(0),
                    pin: PinId(1),
                    source_span: Span::new(0, 0),
                }],
                netclass: None,
                voltage: None,
            },
        ],
        diff_pairs: Vec::new(),
        notes: Vec::new(),
        keepouts: Vec::new(),
        no_connects: Vec::new(),
        ground_domains: Vec::new(),
        pours: Vec::new(),
        stackup: None,
        netclasses: vec![],
        buses: vec![],
        modules: vec![],
        variants: vec![],
        required_processes: std::collections::BTreeSet::new(),
        requirements: None,
        source_span: Span::new(0, 0),
    };
    let diags = synth_validate::run_erc(&board, "t.synth");
    let hits = codes(&diags, "E-SYNTH-NAME-010");
    assert_eq!(hits.len(), 1, "{hits:?}");

    // Tying both units to one rail clears it.
    let mut fixed = board.clone();
    fixed.nets[1].endpoints[0].pin = PinId(0);
    let diags = synth_validate::run_erc(&fixed, "t.synth");
    assert!(codes(&diags, "E-SYNTH-NAME-010").is_empty());
}

// ---------------------------------------------------------------------------
// Configuration surface
// ---------------------------------------------------------------------------

#[test]
fn default_config_is_the_kicad_shaped_table() {
    let config = ErcConfig::default();
    assert_eq!(
        config.pin_conflicts.severity(
            synth_registry::ElectricalType::Output,
            synth_registry::ElectricalType::Output
        ),
        Some(Severity::Error)
    );
    assert_eq!(PinConflictTable::kicad_default(), config.pin_conflicts);
}

// ---------------------------------------------------------------------------
// E-SYNTH-PINMUX-001 — one pin asked to carry two functions
// ---------------------------------------------------------------------------

#[test]
fn pin_mux_conflict_fires_for_two_functions_on_one_pin() {
    // Both connects share `U1.gp0`, so the two function nets merge onto
    // one pin: I²C SCL and UART TX cannot both live there.
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: mcu "rp2350"
  connect U1.gp0 -> "I2C1_SCL"
  connect U1.gp0 -> "UART1_TX"
}"#,
    );
    let hits = codes(&diags, "E-SYNTH-PINMUX-001");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].severity, Severity::Error);
    // The mux rule owns the function-name case, so the generic
    // conflicting-names rule must stay quiet (no duplicate finding).
    assert!(
        codes(&diags, "E-SYNTH-NAME-005").is_empty(),
        "NAME-005 must not double-report a function conflict"
    );
}

#[test]
fn non_function_name_conflict_still_reports_name_005() {
    // Power rails are not functions: the generic rule keeps owning them.
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: regulator "ams1117_3v3"
  component C3: capacitor "c_generic_0603"
  component C4: capacitor "c_generic_0603"
  connect U1.vout -> C3.p1 as "+3V3"
  connect C3.p1 -> C4.p1 as "+5V"
}"#,
    );
    assert!(!codes(&diags, "E-SYNTH-NAME-005").is_empty());
    assert!(codes(&diags, "E-SYNTH-PINMUX-001").is_empty());
}

// ---------------------------------------------------------------------------
// E-SYNTH-PINMUX-002 — a function routed to a pin that cannot carry it
// ---------------------------------------------------------------------------

#[test]
fn pin_function_support_flags_incapable_muxed_pin() {
    // Both pins are muxable (no dedicated I²C peripheral), so the
    // capability-consistency rule cannot see the mistake; the net name
    // says I²C SCL, and gp0 does not list `i2c_scl`.
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: mcu "rp2350"
  connect U1.gp0 -> "I2C1_SCL"
  connect U1.gp1 -> "I2C1_SCL"
}"#,
    );
    let hits = codes(&diags, "E-SYNTH-PINMUX-002");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].severity, Severity::Error);
    // A dedicated-peer net is the protocol rule's case, not ours.
    assert!(
        codes(&diags, "E-SYNTH-I2C-001").is_empty(),
        "I2C-001 must not fire without a dedicated peripheral pin"
    );
}

#[test]
fn pin_function_support_is_quiet_when_the_pin_can_carry_it() {
    // Both pins list `i2c_scl`, so the net is fine.
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: mcu "rp2350"
  component U2: mcu "rp2350"
  connect U1.gp1 -> "I2C1_SCL"
  connect U2.gp1 -> "I2C1_SCL"
}"#,
    );
    assert!(codes(&diags, "E-SYNTH-PINMUX-002").is_empty(), "{diags:?}");
}

#[test]
fn pin_function_support_ignores_passives_and_unrelated_names() {
    // A pull-up resistor has no capabilities and must not be judged; a
    // net whose name implies no function is never checked.
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: mcu "rp2350"
  component R1: resistor "r_generic_0603"
  connect U1.gp1 -> "I2C1_SCL"
  connect R1.p1 -> "I2C1_SCL"
  connect U1.gp2 -> "STATUS_LED"
}"#,
    );
    assert!(codes(&diags, "E-SYNTH-PINMUX-002").is_empty(), "{diags:?}");
}

// ---------------------------------------------------------------------------
// Phase 7 — variants and structured values
// ---------------------------------------------------------------------------

#[test]
fn variant_with_unknown_refdes_is_reported() {
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: mcu "rp2350"
  variant "lite" { dnp U9 }
}"#,
    );
    assert_eq!(codes(&diags, "E-SYNTH-VARIANT-002").len(), 1, "{diags:?}");
}

#[test]
fn duplicate_variant_name_is_reported() {
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: mcu "rp2350"
  variant "lite" { dnp U1 }
  variant "lite" { dnp U1 }
}"#,
    );
    assert_eq!(codes(&diags, "E-SYNTH-VARIANT-001").len(), 1, "{diags:?}");
}

#[test]
fn class_two_ceramic_at_high_bias_warns() {
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: regulator "ams1117_3v3"
  component C1: capacitor "c_generic_0603" dielectric "X7R" voltage "6.3V"
  power "+5V" 5v
  connect U1.vout -> C1.p1 as "+5V"
  connect C1.p2 -> "GND"
  connect U1.gnd -> "GND"
  connect U1.vin -> "VIN"
}"#,
    );
    let hits = codes(&diags, "E-SYNTH-CAP-001");
    assert_eq!(hits.len(), 1, "{diags:?}");
    assert_eq!(hits[0].severity, Severity::Warning);
}

#[test]
fn class_one_ceramic_and_low_bias_stay_quiet() {
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: regulator "ams1117_3v3"
  component C1: capacitor "c_generic_0603" dielectric "C0G" voltage "6.3V"
  component C2: capacitor "c_generic_0603" dielectric "X7R" voltage "50V"
  power "+5V" 5v
  connect U1.vout -> C1.p1 as "+5V"
  connect C1.p2 -> "GND"
  connect U1.vout -> C2.p1 as "+5V"
  connect C2.p2 -> "GND"
  connect U1.gnd -> "GND"
  connect U1.vin -> "VIN"
}"#,
    );
    assert!(codes(&diags, "E-SYNTH-CAP-001").is_empty(), "{diags:?}");
}

#[test]
fn derating_needs_both_dielectric_and_rating() {
    // Without the structured values the rule declines rather than guessing.
    let diags = validate(
        r#"board "t" {
  layers 2
  component U1: regulator "ams1117_3v3"
  component C1: capacitor "c_generic_0603"
  power "+5V" 5v
  connect U1.vout -> C1.p1 as "+5V"
  connect C1.p2 -> "GND"
  connect U1.gnd -> "GND"
  connect U1.vin -> "VIN"
}"#,
    );
    assert!(codes(&diags, "E-SYNTH-CAP-001").is_empty(), "{diags:?}");
}

/// A pin's rating is about the pin, so it is compared against what reaches
/// the pin.
///
/// The exemption used to test the *rail* against `voltage_max_v`, which undid
/// the divider the rule had just computed: a 12 V rail divided to 4 V on an
/// input rated 5 V was still reported, because 12 V exceeds 5 V, while the
/// pin was inside its rating the whole time. The rating sits above the
/// divided output and below the rail, so only the right comparison clears it.
const TWELVE_VOLT_SUPPLY: &str = r#"
id = "test_12v_supply"
kind = "regulator"
description = "12 V rail, declared here so the rail sits above the pin rating"

[operating_conditions]
min_voltage_v = 14.0
max_voltage_v = 40.0
max_current_ma = 1000.0

[[pins]]
name = "gnd"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "vout"
number = "2"
electrical_type = "power_output"
voltage_nominal_v = 12.0

[[pins]]
name = "vin"
number = "3"
electrical_type = "power_input"
"#;

const FIVE_VOLT_TOLERANT: &str = r#"
id = "test_five_volt_tolerant"
kind = "sensor"
description = "3.3 V part with a 5 V-tolerant sense input"

[operating_conditions]
min_voltage_v = 3.0
max_voltage_v = 3.6

[[pins]]
name = "vdd"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "gnd"
number = "2"
electrical_type = "ground_reference"

[[pins]]
name = "sense"
number = "3"
electrical_type = "input"
voltage_max_v = 4.5
"#;

#[test]
fn a_divided_rail_is_judged_against_the_pin_rating_not_the_rail() {
    let mut registry =
        synth_registry::load_dir(&workspace_root().join("registry").join("parts")).unwrap();
    let extra = synth_registry::load_from_strs(&[
        ("test_five_volt_tolerant.synth.toml", FIVE_VOLT_TOLERANT),
        ("test_12v_supply.synth.toml", TWELVE_VOLT_SUPPLY),
    ])
    .unwrap();
    for (_, part) in extra.iter() {
        registry.insert(part.clone());
    }

    // 12 V through 100k/50k puts 4.0 V on the pin: above the 3.3 V supply,
    // so the device-supply check would report it; below the pin's 5 V
    // rating, so the pin's own rating clears it; and below the 12 V rail,
    // which is what the old comparison looked at and refused to clear.
    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "test_12v_supply"
      component U3: sensor "test_five_volt_tolerant"
      component R1: resistor "r_generic_0603" value "100k"
      component R2: resistor "r_generic_0603" value "50k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U2.vout -> R1.p1
      connect R1.p2 -> U3.sense
      connect U3.sense -> R2.p1
      connect R2.p2 -> U1.gnd as "GND"
    }"#;
    let diags = validate_in(src, &registry, &ErcConfig::default());
    assert!(
        codes(&diags, "E-SYNTH-POWER-008").is_empty(),
        "4.0 V is inside the pin's declared 4.5 V rating: {:?}",
        codes(&diags, "E-SYNTH-POWER-008")
    );
}

/// A resistor network with more than two branches is not a divider.
///
/// Keeping the last resistor found on each side turned any network with a
/// branch to a rail and a branch to ground into a two-resistor divider, and
/// the arithmetic that followed described a circuit the board does not have.
/// That suppresses a real overvoltage rather than reporting it, so the
/// exemption now needs exactly one readable resistor to each side.
///
/// Here a second 100k to the 12 V rail puts the true node at 6.0 V, not the
/// 4.0 V the two-resistor reading would have claimed, and 6.0 V is over the
/// pin's 4.5 V rating. The conservative rail check has to stand.
#[test]
fn a_three_branch_resistor_network_is_not_exempted_as_a_divider() {
    let mut registry =
        synth_registry::load_dir(&workspace_root().join("registry").join("parts")).unwrap();
    let extra = synth_registry::load_from_strs(&[
        ("test_five_volt_tolerant.synth.toml", FIVE_VOLT_TOLERANT),
        ("test_12v_supply.synth.toml", TWELVE_VOLT_SUPPLY),
    ])
    .unwrap();
    for (_, part) in extra.iter() {
        registry.insert(part.clone());
    }

    let src = r#"board "t" {
      layers 2
      component U1: regulator "ams1117_3v3"
      component U2: regulator "test_12v_supply"
      component U3: sensor "test_five_volt_tolerant"
      component R1: resistor "r_generic_0603" value "100k"
      component R2: resistor "r_generic_0603" value "50k"
      component R3: resistor "r_generic_0603" value "100k"
      component C1: capacitor "c_generic_0805" value "10u"
      component C2: capacitor "c_generic_0805" value "10u"
      component C3: capacitor "c_generic_0805" value "10u"
      connect U1.vout -> U3.vdd
      connect U2.vout -> R1.p1
      connect R1.p2 -> U3.sense
      connect U3.sense -> R2.p1
      connect R2.p2 -> U1.gnd as "GND"
      // A second branch to the same rail: two resistors up, one down.
      connect U2.vout -> R3.p1
      connect R3.p2 -> U3.sense
    }"#;
    let diags = validate_in(src, &registry, &ErcConfig::default());
    assert_eq!(
        codes(&diags, "E-SYNTH-POWER-008").len(),
        1,
        "two resistors to the rail is not a divider this can reduce to two \
         values, so the rail voltage stands: {:?}",
        codes(&diags, "E-SYNTH-POWER-008")
    );
}

/// The CH340G's `v3` is not a rail with a budget.
///
/// `v3` is the internal LDO's decoupling tap, and the part's 20 mA
/// `max_current_ma` is its own draw rather than anything it can deliver.
/// Once the pin was corrected to `power_output` to match the stock symbol,
/// `PowerBudgetRule` read it as a 20 mA regulator and charged it for whatever
/// sat on the net, so `pass__power_004_sufficient_decoupling` reported two
/// E-SYNTH-POWER-010 overruns on a board that is fine.
#[test]
fn the_ch340g_auxiliary_output_is_not_a_regulator_rail() {
    let src = r#"board "power_anomaly_pass" {
      layers 2
      component U1: ic "ch340g"
      component U2: ic "ch340g"
      component J1: connector "header_1x4"
      component C1: capacitor "c_generic_0603" value "100nF"
      component C2: capacitor "c_generic_0603" value "100nF"

      connect J1.p1 -> U1.vcc
      connect J1.p1 -> U2.vcc
      connect J1.p1 -> C1.p1
      connect J1.p1 -> C2.p1

      connect J1.p2 -> U1.gnd
      connect J1.p2 -> U2.gnd
      connect J1.p2 -> C1.p2
      connect J1.p2 -> C2.p2

      connect U1.v3 -> J1.p3
      connect U2.v3 -> J1.p4
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-010").is_empty(),
        "an internal regulator's decoupling pin supplies no rail: {:?}",
        codes(&diags, "E-SYNTH-POWER-010")
    );
}

// ---------------------------------------------------------------------------
// E-SYNTH-POWER-012 — connector/discrete outside its operating envelope
// ---------------------------------------------------------------------------

/// A connector and a zener with envelopes the tests control, so the rule is
/// judged against declared numbers, not whatever the seed registry carries.
const ENVELOPE_DIODE_TOML: &str = r#"
id = "dz_envelope"
kind = "diode"
kicad_symbol = "Device:D_Zener"
kicad_footprint = "Diode_SMD:D_SOD-123"

[operating_conditions]
min_voltage_v = 4.8
max_voltage_v = 5.4
max_current_ma = 98.0

[[pins]]
name = "anode"
number = "2"
electrical_type = "passive"

[[pins]]
name = "cathode"
number = "1"
electrical_type = "passive"
"#;

const ENVELOPE_REGISTRY: &[(&str, &str)] = &[
    (
        "conn_envelope.synth.toml",
        r#"
id = "conn_envelope"
kind = "connector"
kicad_symbol = "Connector_Generic:Conn_01x02"
kicad_footprint = "Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical"

[operating_conditions]
min_voltage_v = 0.0
max_voltage_v = 250.0
max_current_ma = 1000.0

[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"

[[pins]]
name = "p2"
number = "2"
electrical_type = "passive"
"#,
    ),
    ("dz_envelope.synth.toml", ENVELOPE_DIODE_TOML),
    (
        "load_envelope.synth.toml",
        r#"
id = "load_envelope"
kind = "ic"
kicad_symbol = "Device:U"
kicad_footprint = "Package_TO_SOT_SMD:SOT-23"

[operating_conditions]
min_voltage_v = 4.5
max_voltage_v = 5.5
max_current_ma = 1500.0

[[pins]]
name = "vdd"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "gnd"
number = "2"
electrical_type = "power_input"
"#,
    ),
    (
        "regulator_unrated.synth.toml",
        r#"
id = "regulator_unrated"
kind = "regulator"
kicad_symbol = "Regulator_Linear:AMS1117-3.3"
kicad_footprint = "Package_TO_SOT_SMD:SOT-223-3_TabPin2"

[operating_conditions]
min_voltage_v = 4.5
max_voltage_v = 12.0

[[pins]]
name = "vin"
number = "3"
electrical_type = "power_input"

[[pins]]
name = "gnd"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "vout"
number = "2"
electrical_type = "power_output"
"#,
    ),
    (
        "offboard_gpu_fixture.synth.toml",
        r#"
id = "offboard_gpu_fixture"
kind = "platform_device"
description = "External PCIe accelerator powered by its own PSU feed"

[operating_conditions]
max_current_ma = 2500.0

[[pins]]
name = "vin"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "ground"
number = "2"
electrical_type = "ground_reference"

[provenance.platform]
roles = ["off_board_device"]
families = ["PCIe"]
"#,
    ),
    (
        "parallel_contact_connector.synth.toml",
        r#"
id = "parallel_contact_connector"
kind = "connector"

[[pins]]
name = "v1"
number = "1"
electrical_type = "power_output"

[[pins]]
name = "v2"
number = "2"
electrical_type = "power_output"

[[pins]]
name = "gnd"
number = "3"
electrical_type = "ground_reference"

[provenance.platform]
roles = ["compute_module_socket"]
families = ["test-power-connector"]
contact_current_max_ma = 500.0
"#,
    ),
];

fn validate_envelope(src: &str) -> Vec<Diagnostic> {
    let registry = synth_registry::load_from_strs(ENVELOPE_REGISTRY).expect("parts must load");
    validate_in(src, &registry, &ErcConfig::default())
}

#[test]
fn a_discrete_above_its_declared_voltage_is_an_error() {
    let src = r#"board "t" {
      layers 2
      power "VIN12" 12v
      component J1: connector "conn_envelope"
      component D1: diode "dz_envelope"
      connect J1.p1 -> D1.cathode as "VIN12"
      connect D1.anode -> J1.p2
    }"#;
    let diags = validate_envelope(src);
    let hits = codes(&diags, "E-SYNTH-POWER-012");
    assert_eq!(hits.len(), 1, "the zener clamps a 12V rail: {hits:?}");
    let found = hits[0].found.clone().unwrap_or_default();
    assert!(found.contains("12"), "must quote the rail: {found}");
    // The connector is rated for the rail and stays out of the report.
    let found = hits[0].message.clone().unwrap_or_default();
    assert!(
        found.contains("D1"),
        "the finding names the overstressed part: {found}"
    );
}

#[test]
fn a_part_within_its_envelope_is_clean() {
    let src = r#"board "t" {
      layers 2
      power "V5" 5v
      component J1: connector "conn_envelope"
      component D1: diode "dz_envelope"
      connect J1.p1 -> D1.cathode as "V5"
      connect D1.anode -> J1.p2
    }"#;
    let diags = validate_envelope(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-012").is_empty(),
        "5V is inside the zener's 4.8-5.4V envelope: {:?}",
        codes(&diags, "E-SYNTH-POWER-012")
    );
}

#[test]
fn a_part_with_no_operating_conditions_is_skipped() {
    let registry = synth_registry::load_from_strs(&[
        (
            "conn_bare.synth.toml",
            r#"
id = "conn_bare"
kind = "connector"
kicad_symbol = "Connector_Generic:Conn_01x02"
kicad_footprint = "Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical"

[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"

[[pins]]
name = "p2"
number = "2"
electrical_type = "passive"
"#,
        ),
        ("dz_envelope.synth.toml", ENVELOPE_DIODE_TOML),
    ])
    .expect("parts must load");
    let src = r#"board "t" {
      layers 2
      power "VIN12" 12v
      component J1: connector "conn_bare"
      component D1: diode "dz_envelope"
      connect J1.p1 -> D1.cathode as "VIN12"
      connect J1.p2 -> D1.anode
    }"#;
    let diags = validate_in(src, &registry, &ErcConfig::default());
    let hits = codes(&diags, "E-SYNTH-POWER-012");
    assert_eq!(hits.len(), 1, "only the declared diode is judged: {hits:?}");
    let message = hits[0].message.clone().unwrap_or_default();
    assert!(
        !message.contains("J1"),
        "a part with no envelope has nothing declared to violate: {message}"
    );
}

#[test]
fn a_rail_budget_above_the_part_maximum_is_an_error() {
    let src = r#"board "t" {
      layers 2
      netclass "PWR5" { current 1.5A }
      power "V5" 5v class "PWR5"
      component J1: connector "conn_envelope"
      component D1: diode "dz_envelope"
      connect J1.p1 -> D1.cathode as "V5"
      connect D1.anode -> J1.p2
    }"#;
    let diags = validate_envelope(src);
    let hits = codes(&diags, "E-SYNTH-POWER-012");
    assert_eq!(
        hits.len(),
        2,
        "the connector and the zener both sit on the over-budget rail: {hits:?}"
    );
    let on_connector = hits
        .iter()
        .find(|d| {
            d.entities
                .iter()
                .any(|e| matches!(e, synth_diagnostics::EntityRef::Component { id } if id == "J1"))
        })
        .expect("the connector is judged");
    let found = on_connector.found.clone().unwrap_or_default();
    assert!(
        found.contains("1500"),
        "the finding quotes the budget the rail carries: {found}"
    );
}

#[test]
fn a_coin_cell_holder_cannot_supply_a_fitted_processor_rail() {
    let src = r#"board "coin_cell_processor" {
      layers 2
      power "VBAT" 3v
      component J1: connector "coin_cell_keystone_1058"
      component U1: mcu "atmega328p"
      connect J1.plus -> U1.vcc as "VBAT"
      connect J1.plus -> U1.avcc
      connect J1.minus -> U1.gnd as "GND"
      connect J1.minus -> U1.gnd_2
    }"#;
    let diags = validate(src);
    let connector = codes(&diags, "W-SYNTH-POWER-020")
        .into_iter()
        .find(|diagnostic| {
            diagnostic.entities.iter().any(
                |entity| matches!(entity, synth_diagnostics::EntityRef::Component { id } if id == "J1"),
            )
        })
        .expect("the estimated processor demand must warn against the holder's 10mA rating");
    assert!(
        connector
            .found
            .as_deref()
            .is_some_and(|found| found.contains("200mA")),
        "report the estimated fitted load against the holder rating: {connector:?}"
    );
}

#[test]
fn a_dnp_coin_cell_holder_does_not_create_a_rating_finding() {
    let src = r#"board "optional_coin_cell" {
      layers 2
      power "VBAT" 3v
      component J1: connector "coin_cell_keystone_1058" dnp
      component U1: mcu "atmega328p"
      connect J1.plus -> U1.vcc as "VBAT"
      connect J1.plus -> U1.avcc
      connect J1.minus -> U1.gnd as "GND"
      connect J1.minus -> U1.gnd_2
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-012").is_empty()
            && codes(&diags, "W-SYNTH-POWER-020").is_empty(),
        "an unpopulated holder has no operating envelope to violate: {diags:?}"
    );
}

#[test]
fn ideal_diode_controller_is_not_a_regulator_current_source() {
    let src = r#"board "ideal_diode" {
      layers 2
      power "VIN" 12v
      component J1: connector "micro_usb_b"
      component U1: regulator "lm74700_q1"
      component U2: mcu "stm32f103c8"
      connect J1.vbus -> U1.anode as "VIN"
      connect U1.cathode -> U2.vdd
      connect J1.gnd -> U1.gnd as "GND"
      connect J1.gnd -> U2.vss
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "W-SYNTH-POWER-021").is_empty(),
        "an ideal-diode controller has no regulator output-current rating to verify: {diags:?}"
    );
}

#[test]
fn multi_rail_tree_keeps_an_external_gpu_on_its_separate_psu_feed() {
    let src = r#"board "multi_rail_host" {
      layers 4
      power "BOARD_IN" 12v
      power "BOARD_3V3" 3.3v
      power "GPU_PSU" 12v
      component J1: connector "header_1x4"
      component J2: connector "header_1x4"
      component U1: regulator "mp2307_buck"
      component L1: inductor "l_1210_6r8uh"
      component U2: ic "load_envelope"
      component GPU1: platform_device "offboard_gpu_fixture"
      connect J1.p1 -> U1.in as "BOARD_IN"
      connect U1.sw -> L1.p1
      connect L1.p2 -> U2.vdd as "BOARD_3V3"
      connect J1.p2 -> U1.gnd as "GND"
      connect J1.p2 -> U2.gnd
      connect J2.p1 -> GPU1.vin as "GPU_PSU"
      connect J2.p2 -> GPU1.ground
      connect J2.p2 -> J1.p2
    }"#;
    let mut registry = synth_registry::load_dir(&workspace_root().join("registry/parts"))
        .expect("seed registry loads");
    let fixtures = synth_registry::load_from_strs(ENVELOPE_REGISTRY)
        .expect("reviewed power and external-device fixtures load");
    for (_, part) in fixtures.iter() {
        registry.insert(part.clone());
    }
    let filename = "multi_rail_host.synth".to_string();
    let parse = synth_parser::parse(src, filename.clone());
    let ast = parse.ast.as_ref().expect("golden design parses");
    let lowered = synth_ir::lower(ast, &registry, &filename);
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    let board = lowered.board.expect("golden design lowers");
    let currents = synth_ir::current::rail_currents(&board);
    let current_on = |name: &str| {
        let net = board
            .nets
            .iter()
            .find(|net| net.name == name)
            .unwrap_or_else(|| panic!("missing {name} rail"));
        currents
            .get(&net.id)
            .unwrap_or_else(|| {
                panic!(
                    "no current calculated for {name}: {currents:?}; nets: {:?}",
                    board
                        .nets
                        .iter()
                        .map(|net| (&net.name, &net.endpoints))
                        .collect::<Vec<_>>()
                )
            })
            .ma
    };

    let board_output_ma = current_on("BOARD_3V3");
    let board_input_ma = current_on("BOARD_IN");
    let gpu_input_ma = current_on("GPU_PSU");
    assert!((board_output_ma - 1500.0).abs() < 1e-6, "{currents:?}");
    let expected_board_input_ma = 1500.0 * 3.3 / (12.0 * synth_ir::current::SWITCHING_EFFICIENCY);
    assert!(
        (board_input_ma - expected_board_input_ma).abs() < 1e-6,
        "conversion loss should be charged to the board input: {currents:?}"
    );
    assert!((gpu_input_ma - 2500.0).abs() < 1e-6, "{currents:?}");
    assert!(
        board_input_ma < 500.0,
        "external GPU draw must not be added to the motherboard regulator input: {currents:?}"
    );
}

#[test]
fn connector_capacity_counts_only_power_contacts_tied_in_parallel() {
    let src = r#"board "parallel_power_contacts" {
      layers 2
      power "V5" 5v
      component J1: connector "parallel_contact_connector"
      component U1: ic "load_envelope"
      connect J1.v1 -> U1.vdd as "V5"
      connect J1.v2 -> U1.vdd
      connect J1.gnd -> U1.gnd as "GND"
    }"#;
    let diags = validate_envelope(src);
    let finding = codes(&diags, "W-SYNTH-POWER-020")
        .into_iter()
        .find(|diagnostic| {
            diagnostic.entities.iter().any(
                |entity| matches!(entity, synth_diagnostics::EntityRef::Component { id } if id == "J1"),
            )
        })
        .expect("estimated 1500mA demand exceeds two 500mA parallel contacts");
    let found = finding.found.as_deref().unwrap_or_default();
    assert!(
        found.contains("1000mA") && found.contains("2 parallel contacts"),
        "report the contact count and resulting capacity: {finding:?}"
    );
    assert_eq!(
        finding.severity,
        Severity::Warning,
        "estimated demand is advisory"
    );
}

#[test]
fn connector_rating_is_checked_against_calculated_downstream_demand() {
    let src = r#"board "t" {
      layers 2
      power "V5" 5v
      component J1: connector "conn_envelope"
      component U1: ic "load_envelope"
      connect J1.p1 -> U1.vdd as "V5"
      connect J1.p2 -> U1.gnd as "GND"
    }"#;
    let diags = validate_envelope(src);
    let hits = codes(&diags, "W-SYNTH-POWER-020");
    let connector = hits
        .iter()
        .find(|diagnostic| {
            diagnostic.entities.iter().any(
                |entity| matches!(entity, synth_diagnostics::EntityRef::Component { id } if id == "J1"),
            )
        })
        .expect("the 1A connector must be judged against the 1.5A downstream load");
    assert!(
        connector
            .found
            .as_deref()
            .is_some_and(|found| found.contains("1500mA")),
        "report the calculated load, not just the connector's declared rating: {connector:?}"
    );
}

#[test]
fn known_demand_on_a_regulator_without_a_current_rating_is_unverified() {
    let src = r#"board "t" {
      layers 2
      power "VIN" 5v
      power "VOUT" 3v3
      component J1: connector "conn_envelope"
      component U1: regulator "regulator_unrated"
      component U2: ic "load_envelope"
      connect J1.p1 -> U1.vin as "VIN"
      connect J1.p2 -> U1.gnd as "GND"
      connect U1.vout -> U2.vdd as "VOUT"
      connect U1.gnd -> U2.gnd
    }"#;
    let diags = validate_envelope(src);
    let finding = codes(&diags, "W-SYNTH-POWER-021")
        .into_iter()
        .find(|diagnostic| diagnostic.severity == Severity::Warning)
        .expect("unrated regulator must be unverified, not silently treated as safe");
    assert!(
        finding
            .message
            .as_deref()
            .is_some_and(|message| message.contains("unverified")),
        "finding should preserve uncertainty: {finding:?}"
    );
    assert!(
        finding
            .found
            .as_deref()
            .is_some_and(|found| found.contains("1500mA")),
        "finding should include the known downstream demand: {finding:?}"
    );
}

// ---------------------------------------------------------------------------
// E-SYNTH-POWER-018 — a chip's supply outside its operating range
// ---------------------------------------------------------------------------

#[test]
fn usb_vbus_straight_to_a_3v3_chip_is_an_error() {
    // The wire is not named: the USB socket's VBUS pin alone says it is 5 V.
    let src = r#"board "t" {
      layers 2
      component J1: connector "usb_c_receptacle"
      component U1: mcu "stm32f103c8"
      connect J1.vbus -> U1.vdd
      connect J1.gnd -> U1.vss
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-POWER-018");
    assert_eq!(hits.len(), 1, "{hits:?}");
    let found = hits[0].found.clone().unwrap_or_default();
    assert!(found.contains("5.00V"), "must quote the rail: {found}");
    let message = hits[0].message.clone().unwrap_or_default();
    assert!(message.contains("damaged"), "{message}");
}

#[test]
fn a_chip_on_a_rail_inside_its_range_is_clean() {
    let src = r#"board "t" {
      layers 2
      component J1: connector "header_1x4"
      component U1: mcu "stm32f103c8"
      power "V3V3" 3.3v
      connect J1.p1 -> U1.vdd as "V3V3"
      connect J1.p2 -> U1.vss
    }"#;
    assert!(codes(&validate(src), "E-SYNTH-POWER-018").is_empty());
}

#[test]
fn a_chip_below_its_minimum_supply_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component J1: connector "header_1x4"
      component U1: ic "sht30_dis"
      power "V1V8" 1.8v
      connect J1.p1 -> U1.VDD as "V1V8"
      connect J1.p2 -> U1.VSS
    }"#;
    let diags = validate(src);
    let hits = codes(&diags, "E-SYNTH-POWER-018");
    assert_eq!(hits.len(), 1, "{hits:?}");
    let message = hits[0].message.clone().unwrap_or_default();
    assert!(message.contains("would not start"), "{message}");
}

#[test]
fn a_chips_own_usb_supply_pin_takes_vbus() {
    // The nRF52840's VBUS pin feeds its own 5 V regulator, whatever the
    // rest of the chip allows.
    let src = r#"board "t" {
      layers 2
      component J1: connector "usb_c_receptacle"
      component U1: mcu "nrf52840"
      connect J1.vbus -> U1.vbus
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-018").is_empty(),
        "{:?}",
        codes(&diags, "E-SYNTH-POWER-018")
    );
}

#[test]
fn a_logic_supply_below_the_main_one_is_clean() {
    // VLOGIC at 1.8 V is how an MPU6050 talks to a 1.8 V host; the chip
    // starts on its 3.3 V VDD.
    let src = r#"board "t" {
      layers 2
      component J1: connector "header_1x4"
      component U1: sensor "mpu6050_imu"
      power "V3V3" 3.3v
      power "V1V8" 1.8v
      connect J1.p1 -> U1.vdd as "V3V3"
      connect J1.p3 -> U1.vlogic as "V1V8"
      connect J1.p2 -> U1.gnd
    }"#;
    let diags = validate(src);
    assert!(
        codes(&diags, "E-SYNTH-POWER-018").is_empty(),
        "{:?}",
        codes(&diags, "E-SYNTH-POWER-018")
    );
}

/// A BMP280 wired by its supply and its bus alone does not work: it needs its
/// I/O supply, and CSB and SDO choose the bus and the address. Such a board
/// used to pass.
#[test]
fn a_bmp280_without_its_io_supply_and_mode_pins_is_an_error() {
    let src = r#"board "t" {
      layers 2
      component U2: mcu "atmega328p"
      component U3: sensor "bmp280_pressure"
      connect U2.pc4_sda -> U3.sda
      connect U2.pc5_scl -> U3.scl
      connect U2.vcc -> U3.vdd
      connect U2.gnd -> U3.gnd
    }"#;
    let found: Vec<String> = codes(&validate(src), "E-SYNTH-CONNECT-001")
        .iter()
        .filter_map(|d| d.found.clone())
        .filter(|found| found.contains("`U3."))
        .collect();
    for pin in ["vddio", "gnd2", "csb", "sdo"] {
        let pin = format!("`U3.{pin}`");
        assert!(
            found.iter().any(|f| f.contains(&pin)),
            "{pin} left open is not reported: {found:?}"
        );
    }
}
