# E-SYNTH-PARSE-057 — malformed area block

**Severity:** error
**Stage:** parse

## What this means

An `area` block is not written as the parser expects. An area takes a quoted
name and, between its braces:

- `polygon (<x>, <y>) (<x>, <y>) …`: its outline, at least three vertices in
  board millimetres (required, once),
- `layers "F.Cu", …`: the copper layers it covers (every copper layer when
  left out),
- `limits { … }`: the limits that hold inside it (optional, once).

The code is reported for a name that is not a quoted string, a part of the
block that is none of the three, a second `polygon` or `limits`, and an area
with no polygon. A polygon of fewer than three vertices is
[E-SYNTH-PARSE-055](E-SYNTH-PARSE-055.md), as for every polygon.

## Minimal reproduction

```synth
board "x" {
  layers 4
  area "underFPGA" { limits { min_drill 0.2mm } }
}
```

The area has no `polygon`, so it is nowhere on the board.

## Suggested fix

```synth
area "underFPGA" {
  polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm)
  limits { min_drill 0.2mm }
}
```

See [manufacturing limits](../manufacturing-limits.md#limits-inside-an-area).
