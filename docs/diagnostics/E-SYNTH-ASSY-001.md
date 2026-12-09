# E-SYNTH-ASSY-001 — nothing shows which way round a part goes

**Severity:** error
**Stage:** assembly (`synth assembly`)

## What this means

The part's pads look the same after a quarter or half turn, and that turn
would put a different pin on a pad: an IC turned half way, or a diode with
its anode where its cathode belongs. Nothing on the board shows which way is
right. The silkscreen on the part's side looks the same turned, or is missing,
and no pad differs in shape. A machine follows the placement file, but the
operator who loads the reel, the inspector and anyone reworking the board
need the mark. Without it, a part put down the wrong way round looks right.

Silk the fab clears from the pads does not count, and neither does text.

## Minimal reproduction

An LED (`LED_SMD:LED_0603_1608Metric`) whose footprint has only the two lines
above and below its pads.

## Suggested fix

Use the library footprint, which carries a mark, or draw one at pin 1 or the
cathode on the part's own silkscreen layer, clear of the pads: a dot, a
chamfered corner or a line past the end. See [assembly](../assembly.md).
