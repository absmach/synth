# E-SYNTH-BOARD-006 — finished board larger than its declared outline

**Severity:** error (blocking)
**Stage:** drc — finished board

## What this means

The design declares `outline W x H`, and a finished board (`synth drc
--board`) is larger than that in width or height. A board made to fit an
enclosure or a brief's size limit no longer fits.

## How the check works

The board's size is the bounding box of its `Edge.Cuts`. The check fails when
either side exceeds the declared outline by more than 0.1 mm, a fab's edge
rounding. A smaller board passes.

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline 35mm x 40mm
}
```

Judge a 40 x 40 mm finished board against it.

## Suggested fix

Bring the parts in and shrink the outline to the declared size, or change the
declared outline if the size limit has changed.
