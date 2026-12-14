# E-SYNTH-PLACE-009 — part on the bottom of a single-sided board

**Severity:** error (blocking)
**Stage:** drc — finished board placement

## What this means

A finished board (`synth drc --board`) puts a part on the bottom side, but
the design does not declare `requires double_sided_assembly`. The board
would be quoted and assembled one-sided, and the bottom part would not be
placed.

## How the check works

Each part's side is read from its pads, not from the side its footprint
claims (see [finished boards](../finished-boards.md)). A part on the bottom
is reported unless the design requires double-sided assembly. A part with a
single pin, such as a test point, is exempt: it has nothing to assemble.

## Minimal reproduction

A single-sided design whose finished board has a resistor flipped to `B.Cu`.

## Suggested fix

Move the part to the top, or declare `requires double_sided_assembly` in the
board block if the board is meant to be built with parts on both sides.
