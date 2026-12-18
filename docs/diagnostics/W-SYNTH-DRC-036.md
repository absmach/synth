# W-SYNTH-DRC-036 — switching node leaves its layer or is too thin

**Severity:** warning
**Stage:** drc — routed board

## What this means

The net between a switching converter and its inductor jumps between zero and
the input voltage hundreds of thousands of times a second and carries the whole
output current. Its copper should be short, wide and on the converter's own
layer. The finding names what is wrong on the routed board:

- the net has a via;
- the net runs on an inner layer;
- its widest track is thinner than the converter's known output current needs.
  This is not judged when the net has a copper area, or when the board does not
  say what the output feeds.

The net is found by the part's `switch_node` pin.

## Minimal reproduction

A router takes `SW` through two vias and an inner layer to reach the inductor.

## Suggested fix

Move the inductor and the bootstrap capacitor beside the converter's switch
pin, and keep the net on one layer: `netclass "SW" { layers "F.Cu" }` and
`net "SW" class "SW" { … }`.
