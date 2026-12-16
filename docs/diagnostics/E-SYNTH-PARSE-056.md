# E-SYNTH-PARSE-056 — malformed pour block

**Severity:** error
**Stage:** parse

## What this means

A `pour` block has an attribute the parser does not know, or names no part
to pour around. A pour takes:

- `around REF, …`: one or more parts with a pin on the net (required),
- `layers "F.Cu", …`: the copper layers to fill (default `F.Cu`),
- `margin <length>`: how far the fill extends past the pads (default 0.4 mm).

## Minimal reproduction

```synth
board "x" {
  layers 2
  pour "HI" { layers "F.Cu" }
}
```

The block has no `around` list, so there are no pads to bound the fill.

## Suggested fix

```synth
pour "HI" { around R1, R2 layers "F.Cu" }
```
