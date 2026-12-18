# W-SYNTH-DRC-042 — protection part on a branch of a fast pair

**Severity:** warning
**Stage:** drc — routed board

## What this means

A clamp on a declared `diff_pair` hangs on it at the end of a branch, instead of
the pair running through the clamp's pads.

- The branch reflects part of every edge back into the pair.
- A surge passes the branch point and reaches the chip while the inductance of
  the branch still holds the clamp back.

The length reported is the track between the clamp's nearest pad and the way the
signal takes between the other parts on the net, through vias; the longer of the
two halves counts. The limit of 2 mm is Synth's own. An unrouted pair is not
judged.

## Minimal reproduction

Four two-line clamps stand in a row on the far side of a module socket from the
HDMI connector. Each pair goes straight to the connector and a 5 mm branch leads
back to its clamp.

## Suggested fix

Put the clamp between the connector and the chip, nearest the connector, with its
channels in the same order as the pairs. A part with straight-through pads, such
as `tpd4e02b04`, takes two pairs with no branch at all. When the order does not
match, look for another part or turn this one before adding vias.
