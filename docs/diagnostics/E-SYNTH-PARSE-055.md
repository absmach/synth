# E-SYNTH-PARSE-055 — polygon outline has fewer than three vertices

**Severity:** error
**Stage:** parse

## What this means

A closed polygon needs at least three vertices to enclose an area. One or
two points are a point or a line segment, neither of which is a board, or a
region of copper. The code is reported for `outline polygon`, for the
`polygon` of a [`pour`](../pours.md) and for the `polygon` of an
[`area`](../manufacturing-limits.md).

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline polygon (0mm, 0mm) (40mm, 0mm)
}
```

## Suggested fix

Add vertices until the shape closes with an area, e.g.
`outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm)`. For a two-point
shape (a rectangle or a disc), use `outline <w> x <h>` or
`outline circle <diameter>` instead.

For a `pour`, give the region at least three vertices, e.g.
`polygon (2mm, 2mm) (18mm, 2mm) (18mm, 9mm)`.

For an `area`, the same: `polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm)`.
