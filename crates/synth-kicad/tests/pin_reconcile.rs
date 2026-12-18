// SPDX-License-Identifier: Apache-2.0

//! Regression tests for pin reconciliation against real KiCad symbol
//! libraries. Only meaningful when KiCad is installed locally; the
//! reconciliation silently no-ops otherwise (so these tests assert on
//! live-KiCad inputs only and are skipped in CI without KiCad).

use std::path::Path;

fn workspace_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn build_board(name: &str) -> synth_ir::Board {
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let path = workspace_root().join("fixtures").join("kicad-reference");
    let filename = format!("{name}.synth");
    let src = std::fs::read_to_string(path.join(&filename)).unwrap();
    let parsed = synth_parser::parse(&src, filename.clone());
    let ast = parsed.ast.expect("ast");
    synth_ir::lower(&ast, &registry, &filename)
        .board
        .expect("board")
}

#[test]
fn undriven_nets_ref_usb_cdc() {
    // ref_usb_cdc's +3V3 rail is driven by U2 (AMS1117) vout, a
    // power_out, so it must NOT receive an ERC power driver flag.
    let board = build_board("ref_usb_cdc");
    let layout = synth_layout::layout(&board);
    let placements: std::collections::HashMap<_, _> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    let drivers = synth_kicad::pin_reconcile::undriven_power_nets(&board, &placements);
    for d in &drivers {
        let comp = board.component(d.anchor_component).unwrap();
        assert_ne!(
            comp.refdes, "U2",
            "ref_usb_cdc +3V3 rail (driven by U2.vout) must not receive a PWR_FLAG"
        );
    }
}

#[test]
fn reconcile_fans_out_rp2040_power_legs() {
    if synth_layout::kicad_lib_loader::physical_pins("MCU_RaspberryPi_RP2040:RP2040").is_none() {
        eprintln!("KiCad symbol library not installed locally; skipping pin reconciliation test");
        return;
    }

    // secure_tracker's RP2040 has undeclared physical power legs
    // (ADC_AVDD 43, VREG_VIN 44, USB_VDD 48) that must be fanned onto
    // the rail, and unused GPIOs that must be no-connect.
    let board = build_board("secure_tracker");
    let mut saw_fanout = false;
    for reconciled in synth_kicad::pin_reconcile::reconcile_all(&board) {
        saw_fanout |= !reconciled.power_legs.is_empty();
    }
    assert!(
        saw_fanout,
        "RP2040 power legs should be fanned onto the rail"
    );
}

#[test]
fn usb_uart_vio_rail_gets_a_power_flag() {
    // VIO is fed only through the J_VIO jumper, whose pins are passive, so
    // no pin on the rail is a power output and KiCad ERC would report
    // `power_pin_not_driven` without a flag.
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let filename = "usb_uart.synth";
    let src = std::fs::read_to_string(
        workspace_root()
            .join("qualification")
            .join("class-b")
            .join("usb-uart")
            .join(filename),
    )
    .unwrap();
    let ast = synth_parser::parse(&src, filename.to_string())
        .ast
        .expect("ast");
    let board = synth_ir::lower(&ast, &registry, filename)
        .board
        .expect("board");
    let layout = synth_layout::layout(&board);
    let placements: std::collections::HashMap<_, _> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    let drivers = synth_kicad::pin_reconcile::undriven_power_nets(&board, &placements);
    let vio = drivers
        .iter()
        .find(|d| board.net(d.net).unwrap().name == "VIO")
        .expect("VIO is flagged");
    // U1 (CH342F) has no stock symbol, so it cannot anchor the flag stub.
    let anchor = board.component(vio.anchor_component).unwrap();
    assert!(
        anchor.part.as_ref().unwrap().kicad_symbol.is_some(),
        "anchored on {}",
        anchor.refdes
    );
}

#[test]
fn a_rail_whose_only_power_pins_are_on_generated_symbols_still_gets_a_power_flag() {
    // The buck board's U1 (LMR38010) is drawn from a generated symbol, and no
    // other pin on VIN or GND is a power input, so without a flag KiCad ERC
    // reports `power_pin_not_driven` on both.
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let filename = "buck.synth";
    let src = std::fs::read_to_string(
        workspace_root()
            .join("qualification")
            .join("class-b")
            .join("buck")
            .join(filename),
    )
    .unwrap();
    let ast = synth_parser::parse(&src, filename.to_string())
        .ast
        .expect("ast");
    let board = synth_ir::lower(&ast, &registry, filename)
        .board
        .expect("board");
    let layout = synth_layout::layout(&board);
    let placements: std::collections::HashMap<_, _> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    let drivers = synth_kicad::pin_reconcile::undriven_power_nets(&board, &placements);
    for rail in ["VIN", "GND"] {
        let driver = drivers
            .iter()
            .find(|d| board.net(d.net).unwrap().name == rail)
            .unwrap_or_else(|| panic!("{rail} is flagged"));
        assert!(driver.anchor_terminal.is_some(), "{rail}: {driver:?}");
    }
}

#[test]
fn a_power_pin_marked_no_connect_joins_no_rail() {
    if synth_layout::kicad_lib_loader::physical_pins("FPGA_Lattice:ICE40HX4K-BG121").is_none() {
        eprintln!("KiCad symbol library not installed locally; skipping pin reconciliation test");
        return;
    }

    // The FPGA's PLL grounds (C5, L6) are `no_connect`: Lattice says they must
    // not reach the board's ground. The symbol draws them as power inputs.
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let filename = "ice40_bga_node.synth";
    let src = std::fs::read_to_string(
        workspace_root()
            .join("qualification/class-c/ice40-bga-node")
            .join(filename),
    )
    .unwrap();
    let ast = synth_parser::parse(&src, filename.to_string())
        .ast
        .expect("ast");
    let board = synth_ir::lower(&ast, &registry, filename)
        .board
        .expect("board");
    let fpga = board
        .components
        .iter()
        .position(|component| component.refdes == "U1")
        .expect("U1");
    let reconciled = &synth_kicad::pin_reconcile::reconcile_all(&board)[fpga];
    for ball in ["C5", "L6"] {
        assert!(
            reconciled
                .power_legs
                .iter()
                .all(|leg| leg.pin_number != ball),
            "{ball} is tied to a rail"
        );
        assert!(
            reconciled
                .no_connects
                .iter()
                .any(|pin| pin.pin_number == ball),
            "{ball} has no no-connect marker"
        );
    }
}
