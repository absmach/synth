// SPDX-License-Identifier: Apache-2.0

//! The RP2350 repeats its SPI, UART and I2C functions every four GPIOs
//! (datasheet, "GPIO bank 0 functions"), so every GPIO must list its own.

use std::path::Path;

#[test]
fn every_gpio_lists_its_bus_functions() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts/mcus/rp2350.synth.toml");
    let text = std::fs::read_to_string(path).expect("rp2350 part is readable");
    let spi = ["spi_miso", "spi_cs", "spi_sck", "spi_mosi"];
    let uart = ["uart_tx", "uart_rx"];
    let i2c = ["i2c_sda", "i2c_scl"];
    for gpio in 0..30 {
        let pin = text
            .split("[[pins]]")
            .find(|pin| pin.contains(&format!("name = \"gp{gpio}\"")))
            .unwrap_or_else(|| panic!("gp{gpio} is missing"));
        for function in [spi[gpio % 4], uart[gpio % 2], i2c[gpio % 2]] {
            assert!(
                pin.contains(&format!("\"{function}\"")),
                "gp{gpio} lacks {function}"
            );
        }
    }
}
