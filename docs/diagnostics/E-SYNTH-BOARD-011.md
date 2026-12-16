# E-SYNTH-BOARD-011 — rounded_rect corner radius is too large

**Severity:** error
**Stage:** lowering

## What this means

In `outline rounded_rect <w> x <h> radius <r>`, the corner radius may be
at most half the smaller side. A larger radius asks adjacent corners to
overlap: the straight edges between them would have negative length, and
the "rounded rectangle" would not be the shape written.

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline rounded_rect 60mm x 30mm radius 20mm
}
```

## Suggested fix

Reduce the radius to at most half the smaller side (15 mm here), or use
`outline circle 30mm` if every edge should curve away.
