# E-SYNTH-PROG-002 — programming interface cannot select boot mode

**Severity:** error
**Stage:** erc

## What this means

The MCU's UART bootloader TX and RX pins reach a connector or test pad, but
the boot pin is hard-strapped. A UART bootloader is entered only when the boot
pin is at the bootloader level at reset. A fixed pull-down (or pull-up) with no
jumper, switch, header or test pad cannot select that level, so the serial
connector is a console, not a programming port.

This is distinct from `E-SYNTH-PROG-001`: the missing piece is not copper to
the UART, it is control of the boot strap.

Some parts need a strap *combination*, not one pin, and the straps are not
all of the same kind:

- A **mode-select** strap (`boot_mode`) must be externally selectable so
  the user can drive the download level — ESP32-C3 GPIO9, classic ESP32
  GPIO0, STM32 BOOT0.
- A **level** strap (`boot_strap_low` / `boot_strap_high`) must sit at its
  level at reset but need not be selectable — a pull-up, pull-down or tie
  defines it. ESP32-C3 GPIO8 must be high (pull-up), and GPIO8 does not
  need to reach a header.
- A **not-high** strap (`boot_strap_low_or_floating`) must not be pulled
  high — low or floating is required. Classic ESP32 GPIO2 is held high by
  a pull-up on boards that can never enter serial download.

A header that exposes TX/RX and some other GPIO while the real straps are
inaccessible or wrongly biased is still not a programming port. The
finding names each strap pin that fails its requirement and the level it
needs at reset.

## Minimal reproduction

```synth
board "env_logger" {
  layers 2
  component U2: mcu "stm32f103c8"
  component J2: connector "header_1x4"
  component R_BOOT0: resistor "r_generic_0603" value "10k"

  connect U2.pa9  -> J2.p2
  connect U2.pa10 -> J2.p3
  connect U2.boot0 -> R_BOOT0.p1
  connect R_BOOT0.p2 -> "GND"
}
```

The STM32F103 ROM bootloader samples BOOT0 at reset. Here J2 carries USART1
TX/RX, but BOOT0 is tied low, so the header cannot enter the bootloader.

## Suggested fix

Expose every boot strap pin on the programming header, with a jumper or switch that can
assert the bootloader level. For a bootloader header, four pins are enough:
BOOT, TX, RX, GND (and a pull resistor to the run level). A proper SWD header
is an alternative.

For a board that is deliberately programmed before assembly, socketed, or
programmed on a fixture, record an exemption on the MCU's refdes with the reason:

```synth
waive "E-SYNTH-PROG-002" "U2" "programmed before the USB-C connector is fitted"
```

The finding stays visible as information and carries that reason. A waiver
covers only the MCU it names; a board with two MCUs needs one for each.
