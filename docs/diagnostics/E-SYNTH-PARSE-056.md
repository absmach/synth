# E-SYNTH-PARSE-056 — malformed pour block

**Severity:** error
**Stage:** parse

## What this means

A `pour` block has an attribute the parser does not know, repeats its
`polygon` region, or does not give exactly one region. A pour takes either:

- `around REF, …`: one or more parts with a pin on the net, with an optional
  `margin <length>`, or
- `polygon (x, y) …`: three or more board-coordinate vertices, exactly once,
  with one or more copper `layers` and no margin,
- `layers "F.Cu", …`: the copper layers to fill (default `F.Cu`),
- `margin <length>`: how far an `around` fill extends past the pads (default
  0.4 mm).

## Minimal reproduction

```synth
board "x" {
  layers 2
  pour "HI" { layers "F.Cu" }
}
```

The block has no region to bound the fill.

## Suggested fix

```synth
pour "HI" { around R1, R2 layers "F.Cu" }
```
