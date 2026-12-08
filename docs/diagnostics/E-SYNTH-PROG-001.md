# E-SYNTH-PROG-001 — no reachable programming interface

**Severity:** error
**Stage:** erc

## What this means

An MCU declares a programming interface in the registry (SWD, ISP, or a UART
bootloader), but no complete interface reaches a connector or test pad. The
board may route and pass DRC while still being impossible to program after
assembly.

The rule follows a series resistor, because an SWD or ISP line often has a
100 ohm resistor between the MCU and its header. It does not follow a pull-up
or pull-down into a supply rail: a resistor to VCC or GND is a strap, not a
programming path. A net is a supply rail when it is declared with
`power "NAME" <voltage>` or a power or ground pin sits on it; the net's name
is not used.

The two failure modes are separate:

- `E-SYNTH-PROG-001` — no complete interface reaches an external access point.
- `E-SYNTH-PROG-002` — UART bootloader TX/RX reaches a connector, but the boot
  pin is hard-strapped and cannot select the bootloader.

## Minimal reproduction

```synth
board "sensor_logger" {
  layers 2
  component U2: mcu "atmega328p"
  component U5: memory "w25q128_flash"
  // ATmega ISP pins go only to the flash; no ISP or UART header.
  connect U2.pb3_mosi -> U5.io0
  connect U2.pb4_miso -> U5.io1
  connect U2.pb5_sck  -> U5.clk
  connect U2.pb2_ss   -> U5.cs
}
```

## Suggested fix

Bring every pin of one interface to a connector or test pads:

- SWD: SWDIO, SWCLK; NRST and GND are recommended.
- ISP: MOSI, MISO, SCK, RESET, VCC, GND.
- UART bootloader: TX, RX, GND, and a selectable boot pin.

For a board that is deliberately programmed before assembly, socketed, or
programmed on a fixture, record an exemption on the MCU's refdes with the reason:

```synth
waive "E-SYNTH-PROG-001" "U2" "programmed on the test fixture before assembly"
```

The finding stays visible as information and carries that reason. A waiver
covers only the MCU it names; a board with two MCUs needs one for each.
