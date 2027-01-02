# W-SYNTH-SPI-003 — memory chip select is not held high

**Severity:** warning
**Stage:** erc

## What this means

The chip select of an SPI flash or SRAM has no resistor to a supply. While the
controller is in reset its pins are inputs, so the select floats and the memory
can drive the bus. On an AVR the ISP programmer uses the same MOSI, MISO and
SCK lines, holds the MCU in reset the whole time, and can then fail to read it.

It is also reported when the select has both a pull-up and a pull-down. The two
form a divider, so the level is not guaranteed to be high enough to deselect
the memory.

Not reported when the select is tied to a rail, when a dedicated output such as
the RP2350's `qspi_ss` drives it, or when the memory is not fitted.

## Minimal reproduction

```synth
board "logger" {
  layers 2
  component U1: mcu "atmega328p"
  component U2: memory "w25q128_flash"
  connect U1.pb2_ss -> U2.cs
}
```

## Suggested fix

Add a 10k resistor from the chip select to the memory's supply:

```synth
component R1: resistor "r_generic_0603" value "10k"
connect U2.cs -> R1.p1
connect R1.p2 -> "VCC"
```

If it already has a pull-up, remove the pull-down.
