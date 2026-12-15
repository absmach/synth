# E-SYNTH-STACKUP-001 — stackup does not match `layers`

**Severity:** error
**Stage:** erc — board

## What this means

Two rules share this code:

- The number of `copper` entries in a `stackup` block must equal the board's `layers`. The two describe the same board, so one of them is wrong; Synth does not guess which, and does not export a stackup that contradicts the layer count.
- Every board must have 2, 4, 6 or 8 layers, with or without a `stackup`. Those are the layer counts the exporter writes copper layer names for; any other count would be silently collapsed onto a different stackup, so it is refused instead.

## Minimal reproduction

```synth
board "x" {
  layers 4
  stackup {
    copper 0.035mm
    insulator 1.5mm er 4.4
    copper 0.035mm
  }
}
```

## Suggested fix

Either change `layers` to the number of `copper` entries, or list every copper layer of the intended board:

```synth
layers 2
```

A four-layer stackup has four `copper` entries separated by three `insulator` entries. For a board with a different layer count, change `layers` to 2, 4, 6 or 8: the exporter has no layer table for any other count.
