# W-SYNTH-DRC-034 — surge clamp far from where power enters

**Severity:** warning
**Stage:** drc

## What this means

A TVS diode or varistor between a power rail and ground sits more than 25 mm
(centre to centre) from every connector that rail leads to. The rail is followed
through parts in series, such as a fuse, a polarity transistor or a ferrite, but
not through resistors. A surge then crosses the board before it meets the clamp, and the
inductance of that run adds to the voltage the other parts see.

25 mm is Synth's own limit: the guides say "at the connector" without a number.
A clamp on a data line, or on a rail no connector feeds, is not judged.

## Minimal reproduction

A 12 V input connector on the left edge and its SMAJ15A on the right edge.

## Suggested fix

Place the clamp beside the connector: `placement_hint { near: "J1" priority: hard }`.
