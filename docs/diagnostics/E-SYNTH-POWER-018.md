# E-SYNTH-POWER-018 — a chip's supply outside its operating range

**Severity:** error
**Stage:** erc — power

## What this means

A chip's power pin sits on a rail outside the supply range its registry
entry declares (`operating_conditions.min_voltage_v` / `max_voltage_v`).
Above the range the chip is damaged; below it, it does not start.

Above is judged pin by pin, against the pin's own `voltage_max_v` when
it has one (the nRF52840's `vbus`, made for 5 V) and the chip's maximum
otherwise. Below is judged on the chip's highest supply: a chip starts
when its main supply is in range, and its I/O, logic or core pins (an
MPU6050's `vlogic` at 1.8 V) may sit lower.

The wire from a USB connector's VBUS pin counts as a 5 V rail even when
it has no name, so a USB socket wired straight to a 3.3 V chip is found.

`E-SYNTH-POWER-009` judges a regulator's input and `E-SYNTH-POWER-012`
connectors, diodes and transistors; this rule judges every other chip.
A chip with its own regulator is reported once for its input wire, by
`009`.

## Minimal reproduction

```synth
board "x" {
  component J1: connector "usb_c_receptacle"
  component U1: mcu "stm32f103c8"   // 1.8–3.6V
  connect J1.vbus -> U1.vdd         // VBUS is 5V
  connect J1.gnd -> U1.vss
}
```

## Suggested fix

Supply the chip from a rail inside its range, through a regulator if the
source is higher. If the range itself is wrong, correct it in the
registry, which fixes every design.
