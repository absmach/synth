# W-SYNTH-PLANE-001 — plane pad left for the router

A net class with `plane` floods an inner layer, and the export puts a stitching
via beside each surface pad of the net to reach it. This pad has no legal place
for one: every position is off the board or too close to another pad or via.

The export goes on without that via. The router has to connect the pad with a
track to a via further away. If it cannot, the pad stays open and the board
check reports it.

## What to do

Nothing, when the routed board has no open connection. Otherwise do one of
these:

- Move the part, or give it more room.
- Declare `requires via_in_pad` on a manufacturer that offers it, so the via
  can go in the pad.
