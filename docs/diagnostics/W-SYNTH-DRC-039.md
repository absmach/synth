# W-SYNTH-DRC-039 — fast pair under or beside a converter's inductor

**Severity:** warning
**Stage:** drc — routed board

## What this means

A track of a declared `diff_pair` runs through the noisiest spot on the board:

- under the inductor of a switching converter, on any layer; or
- within 1 mm of it on the inductor's own layer.

The inductor's field leaves its body, and the switching node beside it swings
the full input voltage in nanoseconds. A pair that passes there picks the
ripple up on its two wires unequally, and that part does not cancel.

The inductor is the one on the net of the converter's `switch_node` pin; its
area is the rectangle around its pads. One finding is reported for each pair
and inductor. The 1 mm is Synth's own limit.

## Minimal reproduction

The 3.3 V converter sits between a module and the Ethernet jack, and the router
takes two of the four pairs across the back of the board under its inductor.

## Suggested fix

Place again, before routing: give each pair a lane from its source to its
connector with no converter in it, then put the power block beside the lane.
See the [placement guide](../placement-guide.md).
