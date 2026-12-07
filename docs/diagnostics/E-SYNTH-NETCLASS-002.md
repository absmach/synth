# E-SYNTH-NETCLASS-002 — a netclass's impedance width is too narrow for its current

**Severity:** error
**Stage:** erc

## What this means

A `netclass` declares both an `impedance` target and a `current`, and no
`trace_width`, so Synth derives the width from those two constraints:

- the impedance target fixes the outer-layer microstrip width over the
  declared stackup (IPC-2141);
- the current needs at least the IPC-2221 width on the stackup's thinnest
  copper, at the manufacturer profile's allowed temperature rise.

When the current needs a wider trace than the impedance target allows, no
single width meets both. The exporter never routes a trace narrower than its
current needs, so it would route the class at the current's width and miss
the impedance target. This check reports the conflict instead of choosing for
you.

## Minimal reproduction

```synth
board "b" {
  layers 4
  stackup {
    copper 0.035mm
    insulator 0.1mm er 4.3
    copper 0.035mm
    insulator 1.0mm er 4.4
    copper 0.035mm
    insulator 0.1mm er 4.3
    copper 0.035mm
  }
  netclass "RF50" { impedance 50ohm current 1A }
  component U1: antenna "ant_chip_2g4"
  component C1: capacitor "c_generic_0402" value "1pF"
  connect U1.feed -> C1.p1 as "RF_FEED" class "RF50"
}
```

The 50 ohm trace over 0.1 mm of er 4.3 prepreg is 0.146 mm wide. 1 A on
1 oz copper at a 10 C rise needs about 0.30 mm.

## Suggested fix

Pick the one that matches the design:

1. Move the current-carrying nets into their own class. A controlled-impedance
   signal rarely carries amps; a supply that does rarely needs an impedance
   target.
2. Lower the declared `current` to what the net actually carries.
3. Change the stackup. A thicker outer dielectric widens the trace a given
   impedance needs.

Declaring an explicit `trace_width` also removes the derivation. The
impedance check (`E-SYNTH-IMPEDANCE-*`) and the post-route ampacity check
(`E-SYNTH-DRC-015`) then judge that width against each constraint.

## See also

`E-SYNTH-DRC-015` checks the routed width against the declared current after
routing.
