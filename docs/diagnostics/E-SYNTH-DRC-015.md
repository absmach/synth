# E-SYNTH-DRC-015 — trace too narrow for the current it carries

**Severity:** error
**Stage:** drc

## What this means

A net's routed width is below the IPC-2221 width for the current it carries,
over the layer's copper thickness. The thickness comes from the board's
`stackup` when one is present, and is assumed to be 1 oz (0.035 mm) otherwise.
A 10 degrees Celsius temperature rise is assumed.

The current is the one the net's `netclass` declares. A net with no declared
current that supplies power is judged by what the parts on the board draw
through it:

- what the parts on the rail draw, each one's `max_current_ma`;
- what it passes on through a regulator to the rails that regulator makes,
  and through a part in series (a fuse, a diode, a ferrite) to the rail on its
  other side. A linear regulator takes what it gives; a switching one takes
  the same power at its input voltage, 85 % efficient.

The message names the parts: `carrying 0.45 A for U2 300 mA, U3 for +1V8
150 mA`. A part whose current is unknown, or a load off the board behind a
connector, is not counted, so this never fires for current the board is not
known to carry. A rail in a `plane` class carries its current in the plane and
is not judged.

The estimate is a conservative sizing aid, not a thermal simulation: it
judges the narrowest routed segment on the net — a neck sets the temperature
rise however much copper runs beside it, and there is no length allowance —
and ignores copper planes, thermal vias and neighbouring heat sources. A
narrow via is `W-SYNTH-DRC-020`'s finding, not this one's.

## Minimal reproduction

```synth
board "b" {
  layers 2
  netclass "PWR" {
    trace_width 0.25mm
    current 1.5A
  }
  # … a member net routed at 0.25 mm on 1 oz copper …
}
```

## Suggested fix

The exporter already asks the router for this width: a class with a `current`
is written at the width it needs, and a rail without one gets a design rule
(`.kicad_dru`) with the width its parts' current needs. So this fires when the
router could not keep to it, or when the board was routed by hand.

Give the net a `netclass` with its `current` (the message says how much), so
the exporter routes it at the width that current needs. Or widen the net, add
copper on another layer, split the current across parallel vias and traces, or
move the net to a thicker copper layer.
