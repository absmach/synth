# E-SYNTH-BOARD-012 — polygon outline is degenerate

**Severity:** error
**Stage:** lowering

## What this means

The polygon outline's vertices enclose no area: fewer than three distinct
vertices, or every vertex on one line. The shoelace area is zero, there is
no board to manufacture, and the outline is refused rather than exported
as an empty shape.

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline polygon (0mm, 0mm) (10mm, 0mm) (20mm, 0mm)
}
```

## Suggested fix

Give the outline at least three distinct, non-collinear vertices, e.g.
`outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm) (0mm, 20mm)`.
