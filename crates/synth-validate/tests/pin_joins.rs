// SPDX-License-Identifier: Apache-2.0

//! A registry pin can name the pin of its part it must share a net with
//! (`joins`). A floating one then carries a fix that wires it there, so
//! `synth fix` closes it without a model: NB-IoT gateway runs failed on a
//! buck's floating thermal pad and on the BG95's second supply pads.

use std::path::{Path, PathBuf};

use synth_diagnostics::{Diagnostic, PatchKind};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn registry() -> synth_registry::Registry {
    synth_registry::load_dir(&root().join("registry").join("parts")).unwrap()
}

fn validate(src: &str) -> Vec<Diagnostic> {
    let registry = registry();
    let parse = synth_parser::parse(src, "t.synth");
    let ast = parse.ast.as_ref().expect("source parses");
    let lowered = synth_ir::lower(ast, &registry, "t.synth");
    let mut all = parse.diagnostics;
    all.extend(lowered.diagnostics);
    let board = lowered.board.as_ref().expect("board lowers");
    all.extend(synth_validate::run_erc(board, "t.synth"));
    all
}

fn floating<'a>(diags: &'a [Diagnostic], pin: &str) -> Option<&'a Diagnostic> {
    diags.iter().find(|d| {
        d.code == "E-SYNTH-CONNECT-001"
            && d.found
                .as_deref()
                .is_some_and(|f| f.contains(&format!(".{pin}`")))
    })
}

/// Apply a diagnostic's insert fix to the source.
fn apply(src: &str, d: &Diagnostic) -> String {
    let fix = d.suggested_fixes.first().expect("a fix");
    let PatchKind::InsertAt { at, text } = &fix.kind else {
        panic!("an insert fix, got {:?}", fix.kind);
    };
    format!("{}{}{}", &src[..*at as usize], text, &src[*at as usize..])
}

const BUCK: &str = r#"board "b" {
  layers 4
  component U1: regulator "lmr33640"
  component C1: capacitor "c_generic_0603" value "10uf"
  connect U1.gnd -> C1.p2
  connect U1.vin -> C1.p1
}"#;

#[test]
fn a_floating_thermal_pad_is_wired_to_ground_by_its_fix() {
    let diags = validate(BUCK);
    let pad = floating(&diags, "pad").expect("the pad floats");
    let fix = pad.suggested_fixes.first().expect("the pad has a fix");
    assert!(fix.confidence >= 0.9);
    let fixed = apply(BUCK, pad);
    assert!(fixed.contains("connect U1.pad -> U1.gnd"), "{fixed}");
    assert!(floating(&validate(&fixed), "pad").is_none());
}

#[test]
fn no_fix_while_the_pin_to_join_floats_too() {
    let src = r#"board "b" {
  layers 4
  component U1: regulator "lmr33640"
  component C1: capacitor "c_generic_0603" value "10uf"
  connect U1.vin -> C1.p1
}"#;
    let diags = validate(src);
    let pad = floating(&diags, "pad").expect("the pad floats");
    assert!(pad.suggested_fixes.is_empty());
}

#[test]
fn the_bg95_supply_pads_join_their_rail() {
    let src = r#"board "b" {
  layers 4
  component U1: modem "bg95"
  component C1: capacitor "c_generic_0603" value "100nf"
  connect U1.vbatt -> C1.p1
  connect U1.gnd -> C1.p2
}"#;
    let diags = validate(src);
    let bb = floating(&diags, "vbat_bb_33").expect("vbat_bb_33 floats");
    assert!(apply(src, bb).contains("connect U1.vbat_bb_33 -> U1.vbatt"));
    let rf = floating(&diags, "vbat_rf_52").expect("vbat_rf_52 floats");
    assert!(apply(src, rf).contains("connect U1.vbat_rf_52 -> U1.vbatt"));
    // VBAT_RF's second pad follows its first once that is wired.
    assert!(
        floating(&diags, "vbat_rf_53")
            .unwrap()
            .suggested_fixes
            .is_empty()
    );
}

#[test]
fn every_joins_names_another_pin_of_its_part() {
    for (_, part) in registry().iter() {
        for pin in &part.pins {
            let Some(target) = pin.joins.as_deref() else {
                continue;
            };
            assert_ne!(target, pin.name, "{}.{} joins itself", part.id, pin.name);
            assert!(
                part.pins.iter().any(|p| p.name == target),
                "{}.{} joins `{target}`, which the part does not have",
                part.id,
                pin.name
            );
        }
    }
}

#[test]
fn a_usb_vbus_sense_on_a_test_pad_has_its_source() {
    let base = r#"board "b" {
  layers 4
  component U1: modem "bg95"
  component TP1: testpoint "testpoint_pad_1_5"
  component C1: capacitor "c_generic_0603" value "100nf"
  connect U1.vbatt -> C1.p1
  connect U1.gnd -> C1.p2
  connect U1.usb_vbus -> TP1.p1
}"#;
    let unpowered = |diags: &[Diagnostic], pin: &str| {
        diags.iter().any(|d| {
            d.code == "E-SYNTH-POWER-003"
                && d.found
                    .as_deref()
                    .is_some_and(|f| f.contains(&format!(".{pin}`")))
        })
    };
    assert!(!unpowered(&validate(base), "usb_vbus"));
    // A supply pin on a test pad alone still has no source, whichever pin
    // of that net comes first.
    for vbat in [
        base.replace("connect U1.vbatt -> C1.p1", "connect U1.vbatt -> TP1.p1"),
        base.replace("connect U1.vbatt -> C1.p1", "connect TP1.p1 -> U1.vbatt")
            .replace(
                "connect U1.usb_vbus -> TP1.p1",
                "connect U1.vbatt -> U1.usb_vbus",
            ),
    ] {
        let diags = validate(&vbat);
        assert!(
            diags.iter().any(|d| d.code == "E-SYNTH-POWER-003"),
            "{vbat}"
        );
    }
}

fn rf_crowded(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.code == "E-SYNTH-RF-002")
}

#[test]
fn a_radio_to_one_antenna_connector_is_one_rf_link() {
    let src = r#"board "b" {
  layers 4
  component U1: modem "bg95"
  component J1: connector "ufl_hirose_u_fl_r_smt_1"
  component C1: capacitor "c_generic_0603" value "100nf"
  connect U1.vbatt -> C1.p1
  connect U1.gnd -> C1.p2
  connect U1.main_ant -> J1.in
  connect J1.ext -> U1.gnd
}"#;
    assert!(!rf_crowded(&validate(src)));
}

#[test]
fn two_antennas_on_one_feed_are_still_refused() {
    // The diagnostic's own reproduction.
    let src = r#"board "x" {
  component A1: antenna "ant_chip_2g4"
  component A2: antenna "ant_helical_433mhz"
  component U1: mcu "nrf52840"
  connect U1.ant -> A1.feed
  connect U1.ant -> A2.feed
}"#;
    assert!(rf_crowded(&validate(src)));
}
