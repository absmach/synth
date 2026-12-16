// SPDX-License-Identifier: Apache-2.0

//! Board-level programming-access checks: a board may pass connectivity and
//! DRC while no programming interface reaches a connector or test pad.
//!
//! The three failing shapes are the ones that exposed the gap: a UART console
//! with a hard-strapped boot pin, and two ATmega boards whose ISP pins never
//! leave the board. The positives exercise a series resistor (the common SWD
//! header), a direct ISP header, and a selectable UART boot strap.

use std::fs;
use std::path::{Path, PathBuf};

use synth_diagnostics::{Diagnostic, Severity};
use synth_ir::Board;
use synth_validate::{apply_waivers, run_erc};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn registry() -> synth_registry::Registry {
    synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("seed registry loads")
}

fn board(source: &str, file: &str) -> Board {
    let parse = synth_parser::parse(source, file.to_string());
    let ast = parse.ast.as_ref().expect("source parses");
    synth_ir::lower(ast, &registry(), file)
        .board
        .expect("source lowers")
}

fn board_file(relative: &str) -> Board {
    let path = workspace_root().join(relative);
    let source = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("reading {}: {error}", path.display());
    });
    board(&source, &path.file_name().unwrap().to_string_lossy())
}

fn diagnostics(board: &Board) -> Vec<Diagnostic> {
    run_erc(board, "programming_access.synth")
}

fn hits<'a>(diagnostics: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == code)
        .collect()
}

#[test]
fn the_environment_logger_uart_header_cannot_enter_the_bootloader() {
    let board = board_file("examples/env_logger/env_logger.synth");
    let diagnostics = diagnostics(&board);

    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty(),
        "J2 exposes the bootloader UART, so this is the boot-mode finding: {diagnostics:?}"
    );
    let findings = hits(&diagnostics, "E-SYNTH-PROG-002");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert_eq!(findings[0].severity, Severity::Error);
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(found.contains("U2"), "{found}");
    assert!(found.contains("boot0"), "{found}");
}

#[test]
fn the_atmega_flash_board_has_no_isp_or_uart_access() {
    let board = board_file("examples/sensor_logger/sensor_logger.synth");
    let diagnostics = diagnostics(&board);

    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert!(hits(&diagnostics, "E-SYNTH-PROG-002").is_empty());
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(found.contains("U2"), "{found}");
    assert!(found.contains("ISP"), "{found}");
}

#[test]
fn a_processor_without_programming_capabilities_does_not_request_an_isp_header() {
    const PROCESSOR: &str = r#"
id = "host_processor_fixture"
kind = "processor"
description = "A host processor with no board-level programming pins"

[[pins]]
name = "vcc"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "gnd"
number = "2"
electrical_type = "ground_reference"
"#;
    let mut registry = registry();
    let extra = synth_registry::load_from_strs(&[("host_processor_fixture.synth.toml", PROCESSOR)])
        .expect("processor fixture loads");
    for (_, part) in extra.iter() {
        registry.insert(part.clone());
    }
    let source = r#"board "host_cpu" {
        layers 2
        component U1: processor "host_processor_fixture"
    }"#;
    let parse = synth_parser::parse(source, "host_cpu.synth".to_string());
    let ast = parse.ast.as_ref().expect("source parses");
    let board = synth_ir::lower(ast, &registry, "host_cpu.synth")
        .board
        .expect("source lowers");
    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty(),
        "a processor with no declared programming capability cannot be assumed to need ISP: {diagnostics:?}"
    );
}

#[test]
fn an_unpopulated_avr_does_not_create_a_programming_obligation() {
    let board = board(
        r#"board "optional_mcu" {
            layers 2
            component U1: mcu "atmega328p" dnp
        }"#,
        "optional_mcu.synth",
    );
    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty(),
        "unpopulated MCU must not require an on-board provisioning path: {diagnostics:?}"
    );
}

#[test]
fn a_battery_atmega_board_with_only_a_probe_header_is_unprogrammable() {
    let board = board(
        r#"board "soil_sensor" {
            layers 2
            component U1: mcu "atmega328p"
            component J1: connector "header_1x2"
            component J2: connector "header_1x3"

            connect J1.p1 -> U1.vcc
            connect J1.p1 -> U1.avcc
            connect J1.p2 -> U1.gnd
            connect J1.p2 -> U1.gnd_2
            connect U1.pd7 -> J2.p1
            connect U1.pc0 -> J2.p2
            connect J1.p2 -> J2.p3
        }"#,
        "soil_sensor.synth",
    );

    let diagnostics = diagnostics(&board);
    assert_eq!(
        hits(&diagnostics, "E-SYNTH-PROG-001").len(),
        1,
        "{diagnostics:?}"
    );
    assert!(hits(&diagnostics, "E-SYNTH-PROG-002").is_empty());
}

#[test]
fn swd_through_series_resistors_counts_as_a_programming_path() {
    let board = board(
        r#"board "swd" {
            layers 2
            component U1: mcu "stm32f103c8"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"

            connect U1.pa13 -> R1.p1
            connect R1.p2 -> J1.p2
            connect U1.pa14 -> R2.p1
            connect R2.p2 -> J1.p3
            connect U1.nrst -> J1.p5
        }"#,
        "swd.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

#[test]
fn a_complete_isp_header_counts_as_a_programming_path() {
    let board = board(
        r#"board "isp" {
            layers 2
            component U1: mcu "atmega328p"
            component J1: connector "header_1x6_prog"

            connect U1.pb3_mosi -> J1.p1
            connect U1.pb4_miso -> J1.p2
            connect U1.pb5_sck  -> J1.p3
            connect U1.reset    -> J1.p4
        }"#,
        "isp.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

#[test]
fn a_uart_boot_header_with_a_selectable_boot_pin_counts_as_a_programming_path() {
    let board = board(
        r#"board "uart_boot" {
            layers 2
            component U1: mcu "stm32f103c8"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"

            connect U1.pa9  -> J1.p1
            connect U1.pa10 -> J1.p2
            connect U1.boot0 -> J1.p3
            connect U1.boot0 -> R1.p1
            connect R1.p2 -> "GND"
        }"#,
        "uart_boot.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

#[test]
fn a_complete_swd_path_does_not_require_a_selectable_boot_pin() {
    let board = board(
        r#"board "swd_and_strapped_boot" {
            layers 2
            component U1: mcu "stm32f103c8"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"
            component R_BOOT0: resistor "r_generic_0603"

            connect U1.pa13 -> R1.p1
            connect R1.p2 -> J1.p2
            connect U1.pa14 -> R2.p1
            connect R2.p2 -> J1.p3
            connect U1.boot0 -> R_BOOT0.p1
            connect R_BOOT0.p2 -> "GND"
        }"#,
        "swd_and_strapped_boot.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

#[test]
fn a_waiver_on_the_mcu_records_a_preprogrammed_exemption() {
    let source = r#"board "preprogrammed" {
        layers 2
        waive "E-SYNTH-PROG-001" "U1" "programmed on the fixture before assembly"
        component U1: mcu "atmega328p"
        component J1: connector "header_1x2"
        connect J1.p1 -> U1.vcc
        connect J1.p2 -> U1.gnd
    }"#;
    let board = board(source, "preprogrammed.synth");
    let mut diagnostics = diagnostics(&board);

    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert_eq!(findings[0].severity, Severity::Info);

    apply_waivers(&board, "preprogrammed.synth", &mut diagnostics);
    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert!(
        findings[0].waived.is_some(),
        "the exemption stays a visible waived finding: {findings:?}"
    );
}

#[test]
fn a_waiver_on_the_other_programming_code_does_not_hide_the_finding() {
    let source = r#"board "preprogrammed" {
        layers 2
        waive "E-SYNTH-PROG-002" "U1" "this code is not the one that fires"
        component U1: mcu "atmega328p"
        component J1: connector "header_1x2"
        connect J1.p1 -> U1.vcc
        connect J1.p2 -> U1.gnd
    }"#;
    let board = board(source, "preprogrammed.synth");
    let diagnostics = diagnostics(&board);

    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert_eq!(findings[0].severity, Severity::Error);
    assert!(findings[0].waived.is_none());
}

#[test]
fn a_waiver_on_the_board_name_does_not_exempt_an_mcu() {
    let source = r#"board "preprogrammed" {
        layers 2
        waive "E-SYNTH-PROG-001" "preprogrammed" "programmed on the fixture before assembly"
        component U1: mcu "atmega328p"
        component J1: connector "header_1x2"
        connect J1.p1 -> U1.vcc
        connect J1.p2 -> U1.gnd
    }"#;
    let board = board(source, "preprogrammed.synth");
    let mut diagnostics = diagnostics(&board);
    apply_waivers(&board, "preprogrammed.synth", &mut diagnostics);

    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert_eq!(findings[0].severity, Severity::Error);
    assert!(findings[0].waived.is_none(), "{findings:?}");
}

#[test]
fn one_waiver_covers_only_the_mcu_it_names() {
    let source = r#"board "two_mcus" {
        layers 2
        waive "E-SYNTH-PROG-001" "U1" "programmed on the fixture before assembly"
        component U1: mcu "atmega328p"
        component U2: mcu "atmega328p"
        component J1: connector "header_1x2"
        connect J1.p1 -> U1.vcc
        connect J1.p2 -> U1.gnd
        connect J1.p1 -> U2.vcc
        connect J1.p2 -> U2.gnd
    }"#;
    let board = board(source, "two_mcus.synth");
    let diagnostics = diagnostics(&board);

    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 2, "{diagnostics:?}");
    let u1 = findings
        .iter()
        .find(|d| d.found.as_deref().is_some_and(|f| f.starts_with("U1 ")))
        .expect("U1 finding");
    let u2 = findings
        .iter()
        .find(|d| d.found.as_deref().is_some_and(|f| f.starts_with("U2 ")))
        .expect("U2 finding");
    assert_eq!(u1.severity, Severity::Info, "{u1:?}");
    assert_eq!(u2.severity, Severity::Error, "{u2:?}");
}

#[test]
fn a_signal_net_named_like_a_rail_is_still_followed() {
    let board = board(
        r#"board "swd_named" {
            layers 2
            component U1: mcu "stm32f103c8"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"

            connect U1.pa13 -> R1.p1
            connect R1.p2 -> J1.p2 as "VDD_SWDIO"
            connect U1.pa14 -> R2.p1
            connect R2.p2 -> J1.p3 as "VBUS_SWCLK"
            connect U1.nrst -> J1.p5
        }"#,
        "swd_named.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

#[test]
fn an_atmega_uart_header_is_not_a_programming_path() {
    let board = board(
        r#"board "atmega_uart" {
            layers 2
            component U1: mcu "atmega328p"
            component J1: connector "header_1x3"
            connect U1.pd1_tx -> J1.p1
            connect U1.pd0_rx -> J1.p2
            connect U1.gnd -> J1.p3
        }"#,
        "atmega_uart.synth",
    );

    let diagnostics = diagnostics(&board);
    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    assert!(hits(&diagnostics, "E-SYNTH-PROG-002").is_empty());
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(!found.contains("UART"), "ISP only: {found}");
}

/// Regression: the ESP32-C3 enters UART download only with GPIO9 low and
/// GPIO8 high at reset. GPIO2 selects nothing, so a header carrying TX/RX
/// and a selectable GPIO2 while GPIO8/GPIO9 are inaccessible must not pass.
#[test]
fn esp32_c3_uart_header_with_only_gpio2_selectable_cannot_enter_download_mode() {
    let board = board(
        r#"board "esp32_c3_straps" {
            layers 2
            component U1: mcu "esp32_c3_mini"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"

            connect U1.txd0 -> J1.p1
            connect U1.rxd0 -> J1.p2
            connect U1.io2  -> J1.p3
            connect U1.io9  -> R1.p1
            connect R1.p2   -> "GND"
        }"#,
        "esp32_c3_straps.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty(),
        "TX/RX reach the header, so this is the boot-strap finding: {diagnostics:?}"
    );
    let findings = hits(&diagnostics, "E-SYNTH-PROG-002");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(found.contains("io9"), "{found}");
    assert!(found.contains("io8"), "{found}");
}

/// The valid ESP32-C3 shape: GPIO9 (the mode-select strap) on the header,
/// GPIO8 held high by a pull-up. GPIO8 must be high at reset but need not
/// be externally selectable.
#[test]
fn esp32_c3_selectable_gpio9_with_gpio8_pulled_up_counts_as_a_programming_path() {
    let board = board(
        r#"board "esp32_c3_straps_ok" {
            layers 2
            component U1: mcu "esp32_c3_mini"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"

            connect U1.txd0 -> J1.p1
            connect U1.rxd0 -> J1.p2
            connect U1.io9  -> J1.p3
            connect U1.io8  -> R1.p1
            connect R1.p2   -> U1.vdd
        }"#,
        "esp32_c3_straps_ok.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

/// PA14 is BOOT0 (and SWCLK) on the STM32G030: a UART-only board exposing
/// PA14 as a selectable strap has a boot-mode pin and must not be reported
/// as having none.
#[test]
fn stm32g030_pa14_boot0_selectable_counts_as_a_programming_path() {
    for (part, tx, rx, boot) in [
        ("stm32g030", "pa9", "pa10", "pa14"),
        ("stm32g030k8_lqfp32", "PA9", "PA10", "PA14"),
    ] {
        let source = format!(
            r#"board "g030_uart_boot" {{
                layers 2
                component U1: mcu "{part}"
                component J1: connector "header_1x5"
                component R1: resistor "r_generic_0603"

                connect U1.{tx}   -> J1.p1
                connect U1.{rx}   -> J1.p2
                connect U1.{boot} -> J1.p3
                connect U1.{boot} -> R1.p1
                connect R1.p2     -> "GND"
            }}"#
        );
        let board = board(&source, "g030_uart_boot.synth");

        let diagnostics = diagnostics(&board);
        assert!(
            hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
                && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
            "{part}: {diagnostics:?}"
        );
    }
}

/// Classic ESP32 serial download needs GPIO0 low (selectable here) and
/// GPIO2 low or floating. A board that pulls GPIO2 high can never enter
/// download mode, selectable GPIO0 notwithstanding.
#[test]
fn esp32_wroom_gpio2_held_high_cannot_enter_serial_download() {
    let board = board(
        r#"board "esp32_gpio2_high" {
            layers 2
            component U1: mcu "esp32_wroom_32"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"

            connect U1.io1_tx -> J1.p1
            connect U1.io3_rx -> J1.p2
            connect U1.io0    -> J1.p3
            connect U1.io2    -> R1.p1
            connect R1.p2     -> U1.vdd
        }"#,
        "esp32_gpio2_high.synth",
    );

    let diagnostics = diagnostics(&board);
    let findings = hits(&diagnostics, "E-SYNTH-PROG-002");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(found.contains("io2"), "{found}");
}

#[test]
fn esp32_wroom_gpio2_floating_counts_as_a_programming_path() {
    let board = board(
        r#"board "esp32_gpio2_floating" {
            layers 2
            component U1: mcu "esp32_wroom_32"
            component J1: connector "header_1x5"

            connect U1.io1_tx -> J1.p1
            connect U1.io3_rx -> J1.p2
            connect U1.io0    -> J1.p3
        }"#,
        "esp32_gpio2_floating.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

/// A pull-down to a ground rail declared under another name (`power "VSS"
/// 0v`, with no ground-reference pin on the segment) is a defined-low bias,
/// not a pull-up: a declared 0 V net is ground even though every
/// declared-voltage net reads as a supply elsewhere.
#[test]
fn esp32_wroom_gpio2_pulled_down_to_a_vss_rail_counts_as_a_programming_path() {
    let board = board(
        r#"board "esp32_gpio2_vss" {
            layers 2
            component U1: mcu "esp32_wroom_32"
            component J1: connector "header_1x5"
            component R1: resistor "r_generic_0603"
            power "VSS" 0v { R1.p2 }

            connect U1.io1_tx -> J1.p1
            connect U1.io3_rx -> J1.p2
            connect U1.io0    -> J1.p3
            connect U1.io2    -> R1.p1
        }"#,
        "esp32_gpio2_vss.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "{diagnostics:?}"
    );
}

/// The ESP32-C3 programmed through its USB Serial/JTAG controller: D+ and
/// D- reach the USB-C receptacle through 22 Ω series resistors and nothing
/// else leaves the board. esptool resets the chip into download mode over
/// USB, so no UART header and no boot strap is needed.
#[test]
fn esp32_c3_native_usb_to_a_receptacle_counts_as_a_programming_path() {
    let board = board(
        r#"board "esp32_c3_native_usb" {
            layers 2
            component U1: mcu "esp32_c3_mini"
            component J1: connector "usb_c_receptacle"
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"

            connect U1.io19 -> R1.p1
            connect R1.p2   -> J1.dp
            connect U1.io18 -> R2.p1
            connect R2.p2   -> J1.dn
        }"#,
        "esp32_c3_native_usb.synth",
    );

    let diagnostics = diagnostics(&board);
    assert!(
        hits(&diagnostics, "E-SYNTH-PROG-001").is_empty()
            && hits(&diagnostics, "E-SYNTH-PROG-002").is_empty(),
        "USB D+/D- reach the receptacle: {diagnostics:?}"
    );
}

/// Only D+ leaves the board: half a USB path is no path, and the finding
/// names the USB bootloader among what the part offers.
#[test]
fn esp32_c3_with_only_usb_d_plus_on_the_receptacle_is_unprogrammable() {
    let board = board(
        r#"board "esp32_c3_half_usb" {
            layers 2
            component U1: mcu "esp32_c3_mini"
            component J1: connector "usb_c_receptacle"

            connect U1.io19 -> J1.dp
        }"#,
        "esp32_c3_half_usb.synth",
    );

    let diagnostics = diagnostics(&board);
    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(found.contains("USB bootloader"), "{found}");
}

/// An STM32F103 has USB pins but no USB bootloader in ROM: its USB to a
/// receptacle is not a way to program a blank part, so SWD is still owed.
#[test]
fn stm32f103_usb_alone_is_not_a_programming_path() {
    let board = board(
        r#"board "stm32f103_usb_only" {
            layers 2
            component U1: mcu "stm32f103c8"
            component J1: connector "usb_c_receptacle"

            connect U1.pa12 -> J1.dp
            connect U1.pa11 -> J1.dn
        }"#,
        "stm32f103_usb_only.synth",
    );

    let diagnostics = diagnostics(&board);
    let findings = hits(&diagnostics, "E-SYNTH-PROG-001");
    assert_eq!(findings.len(), 1, "{diagnostics:?}");
    let found = findings[0].found.as_deref().unwrap_or_default();
    assert!(!found.contains("USB bootloader"), "{found}");
}
