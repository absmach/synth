// SPDX-License-Identifier: Apache-2.0

//! `E-SYNTH-USB-003`: a USB 2.0 device may put at most 10 µF on VBUS at
//! plug-in, unless something limits the current that charges the rest.

use std::path::{Path, PathBuf};

use synth_diagnostics::{Diagnostic, Severity};

fn registry_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("registry")
        .join("parts")
}

fn erc(body: &str) -> Vec<Diagnostic> {
    let src = format!("board \"b\" {{\n  layers 2\n{body}\n}}");
    let filename = "usb_vbus.synth".to_string();
    let parse = synth_parser::parse(&src, filename.clone());
    let ast = parse.ast.as_ref().expect("source must parse");
    let registry = synth_registry::load_dir(&registry_dir()).expect("registry must load");
    let lowered = synth_ir::lower(ast, &registry, &filename);
    let board = lowered.board.as_ref().expect("board must lower");
    synth_validate::run_erc(board, &filename)
}

fn usb_003(body: &str) -> Vec<Diagnostic> {
    let mut found = erc(body);
    found.retain(|d| d.code == "E-SYNTH-USB-003");
    found
}

/// `connector` feeding a regulator, with the given capacitors from VBUS to
/// ground.
fn on_vbus(connector: &str, caps: &[&str]) -> String {
    use std::fmt::Write as _;
    let mut body = format!(
        "  component J1: connector \"{connector}\"
  component U9: regulator \"ams1117_3v3\"
  connect J1.vbus -> U9.vin
  connect J1.gnd -> U9.gnd\n"
    );
    for (i, value) in caps.iter().enumerate() {
        let c = format!("C{}", i + 1);
        let _ = writeln!(
            body,
            "  component {c}: capacitor \"c_generic_0805\" {value}\n  \
             connect J1.vbus -> {c}.p1\n  connect J1.gnd -> {c}.p2"
        );
    }
    body
}

#[test]
fn bulk_over_the_limit_is_a_warning_that_names_the_capacitors() {
    for connector in ["usb_c_receptacle", "micro_usb_b"] {
        let found = usb_003(&on_vbus(connector, &["value \"10uF\"", "value \"22uF\""]));
        assert_eq!(found.len(), 1, "{connector}: {found:?}");
        assert_eq!(found[0].severity, Severity::Warning);
        let text = found[0].found.as_deref().unwrap_or_default();
        assert!(
            text.contains("32.0 µF") && text.contains("J1") && text.contains("C1, C2"),
            "{text}"
        );
    }
}

#[test]
fn ten_microfarads_with_a_bypass_passes() {
    let found = usb_003(&on_vbus(
        "usb_c_receptacle",
        &["value \"10uF\"", "value \"100nF\""],
    ));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn unfitted_and_unreadable_capacitors_are_not_counted() {
    let found = usb_003(&on_vbus(
        "usb_c_receptacle",
        &["value \"10uF\"", "value \"22uF\" dnp", ""],
    ));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_fuse_does_not_limit_the_surge() {
    let fuse = "\n  component F1: fuse \"polyfuse_500ma\" value \"500mA\"
  component C9: capacitor \"c_generic_0805\" value \"22uF\"
  connect J1.vbus -> F1.p1
  connect F1.p2 -> C9.p1
  connect J1.gnd -> C9.p2";
    let found = usb_003(&format!("{}{fuse}", on_vbus("usb_c_receptacle", &[])));
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn bulk_behind_the_regulator_is_not_counted() {
    let body = format!(
        "{}\n  component C8: capacitor \"c_generic_0805\" value \"22uF\"
  component C9: capacitor \"c_generic_0805\" value \"22uF\"
  connect U9.vout -> C8.p1
  connect U9.vout -> C9.p1
  connect J1.gnd -> C8.p2
  connect J1.gnd -> C9.p2",
        on_vbus("usb_c_receptacle", &["value \"10uF\""])
    );
    let found = erc(&body);
    // One 10 µF input capacitor satisfies the regulator and USB together.
    assert!(
        !found
            .iter()
            .any(|d| matches!(d.code.as_str(), "E-SYNTH-USB-003" | "E-SYNTH-POWER-001")),
        "{found:?}"
    );
}

#[test]
fn a_board_that_drives_vbus_is_the_host_and_may_have_bulk() {
    let body = format!(
        "{}\n  component U1: regulator \"ams1117_5v\"
  connect U1.vout -> J1.vbus
  connect J1.gnd -> U1.gnd",
        on_vbus("usb_c_receptacle", &["value \"100uF\""])
    );
    let found = usb_003(&body);
    assert!(found.is_empty(), "{found:?}");
}
