# W-SYNTH-DRC-035 — bulk capacitor far from its rail

**Severity:** warning
**Stage:** drc

## What this means

A capacitor of 22 uF or more from a rail to ground is more than 30 mm (centre
to centre) from every part that rail joins: connector, converter, inductor,
switch or load. At that distance it holds up neither the input nor a load, and
it usually landed there because it is big and nothing said where it belongs.

Capacitors, resistors, diodes, LEDs and test points on the rail do not count as
parts it could serve. 30 mm is Synth's own limit. Small capacitors have their
own, tighter rule (`W-SYNTH-PLACE-008`).

## Minimal reproduction

A 47 uF electrolytic in the corner opposite the converter it feeds.

## Suggested fix

Give the capacitor a hint toward the input or the converter:
`placement_hint { near: "U1" priority: hard }`.
