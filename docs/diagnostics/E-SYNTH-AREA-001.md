# E-SYNTH-AREA-001 — area cannot be drawn

**Severity:** error
**Stage:** erc — board

## What this means

An `area` block describes a place the exporter cannot put on the board:

- a layer in `layers` is not a copper layer of this board, or
- its polygon encloses nothing, because its vertices lie on one line.

The export writes each area as a KiCad rule area and its limits as a rule
that names it. An area that is not on the board would leave a rule that
holds nowhere, and copper the design meant to be held to the area's limits
would be held to the board's.

## Minimal reproduction

```synth
board "x" {
  layers 4
  area "underFPGA" {
    polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm)
    layers "F.Cu", "In3.Cu"
  }
}
```

A four-layer board has `F.Cu`, `In1.Cu`, `In2.Cu` and `B.Cu`.

## Suggested fix

Name only copper layers the board has, or leave `layers` out to cover them
all, and give the polygon at least three vertices that are not on one line.
See [manufacturing limits](../manufacturing-limits.md#limits-inside-an-area).
