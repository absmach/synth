# E-SYNTH-POWER-003 — power input without a source

**Severity:** error
**Stage:** erc — power

## What this means

A `power_input` pin sits on a net with nothing on it that could be supplying
power.

Three things count as a supply:

- a `power_output` pin — a regulator's output, a charger's;
- a pin of a `connector`, `jack` or `receptacle`, because the net leaves the
  board and what drives it there is not in the source. A pin made for a signal,
  such as USB data, is not a supply;
- a passive whose **other** terminal is on a net that is neither this one nor a
  ground — a ferrite bead, a fuse or a series resistor feeding a rail from
  another rail.

A capacitor is not a supply, however many of them a net carries: it blocks
direct current. That also finds a ground pin which only reaches a capacitor.
Treating
every passive as a supply made this rule unable to fire on any board that
satisfies `E-SYNTH-POWER-001`, which is the rule that requires the decoupling.

## Minimal reproduction

```synth
board "x" {
  component U1: mcu "stm32g030"
  component U2: mcu "stm32g030"
  connect U1.vdd -> U2.vdd  // no supply anywhere
}
```

The same board with a 100 nF from `vdd` to `vss` still reports it.

## Suggested fix

Wire the rail to a regulator output, a battery, or an external power
connector. A capacitor on the rail is decoupling, not a feed.

A USB VBUS sense pin (capability `usb_vbus`, such as a modem's `USB_VBUS`)
on a test pad is fed by the USB host through that pad, so it is not
reported, when every supply pin on the net is such a sense.
