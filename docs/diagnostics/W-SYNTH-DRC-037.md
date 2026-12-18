# W-SYNTH-DRC-037 — parts crammed beside unused board

**Severity:** warning
**Stage:** drc

## What this means

At least 60% of the small parts sit in crowded spots (more than 55% of the
15 x 15 mm around them is covered) while at least 10% of the board, and 300 mm2,
is unused. Unused means free rectangles no narrower than 8 mm; anything narrower
is a routing channel. The message gives the largest one.

Such a board is harder to route, solder and repair than the same board with its
parts spread out. A board that is dense everywhere, or roomy everywhere, is not
reported, nor is one with fewer than 30 small parts. The limits are Synth's own.

## Minimal reproduction

Sixty-four resistors in one corner of a 60 x 60 mm board.

## Suggested fix

Move whole blocks, each converter or chip with its own parts, into the unused
area, nearest the connector they serve ([placement guide](../placement-guide.md)).
If the area is under a plug-in module, say so on its socket:
`covers "-30 -37 25 3"`.

On a board with parts on both sides only the top is judged. The back is meant to hold
tight clusters under the chips they serve, with bare board between them; see the
[placement guide](../placement-guide.md).
