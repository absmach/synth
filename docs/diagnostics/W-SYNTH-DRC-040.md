# W-SYNTH-DRC-040 — signal routed under a converter

**Severity:** warning
**Stage:** drc — routed board

## What this means

A track that has nothing to do with a switching converter runs under it, on the
converter's own layer, between its rows of pins.

That space belongs to the converter's ground. A track there:

- cuts the ground pin off from the exposed pad, so the pin's switching current
  has to go down to a plane and up again; and
- passes a few tenths of a millimetre from the switching node, which swings the
  full input voltage in nanoseconds.

No clearance rule objects, and an autorouter sees free board. The converter is
the part with a `switch_node` pin. Its own nets and ground are not reported, and
neither is a track on another layer. One finding is reported for each net.

## Minimal reproduction

A router takes an SD card's clock from one side of a 5 V converter to the other,
between the pins and the exposed pad.

## Suggested fix

Lay ground copper between the pins and the exposed pad before routing, then
route the signal around the converter.
