# E-SYNTH-STACKUP-001 — stackup does not match `layers`

**Severity:** error
**Stage:** erc — board

## What this means

Two rules share this code:

- The number of `copper` entries in a `stackup` block must equal the board's `layers`. The two describe the same board, so one of them is wrong; Synth does not guess which, and does not export a stackup that contradicts the layer count.
- Use an even copper count from 2 through 32, with or without a declared stackup. A 32-layer board has two outer faces and 30 inner layers.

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

A four-layer stackup has four `copper` entries separated by three `insulator` entries. For any supported count, put one insulator between each pair of neighboring copper layers.

Above eight layers, the default geometry uses a nominal 1.6 mm board
with 35 µm outer foil, 15.2 µm inner foil and uniform dielectric spacing.
This fallback describes an assumed stack. Supply the actual construction
from the fabricator for electrical analysis.
