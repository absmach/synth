# E-SYNTH-PARSE-052 — rounded_rect outline is missing its corner radius

**Severity:** error
**Stage:** parse

## What this means

`outline rounded_rect <width> x <height>` needs the corner radius that
turns the rectangle's corners into quarter-circles; without `radius <r>`
the statement does not say how round the corners are, so it is refused
rather than guessed.

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline rounded_rect 60mm x 30mm
}
```

## Suggested fix

Add the radius: `outline rounded_rect 60mm x 30mm radius 3mm`. Or write
the plain rectangle form, `outline 60mm x 30mm`, if the corners are
square.
