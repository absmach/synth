# E-SYNTH-BOARD-013 — duplicate minimum statement

**Severity:** error
**Stage:** lowering

## What this means

The board declares a second `minimum` block. The first one stands and the
second is refused, so the smallest copper a design allows cannot depend on
statement order.

## Minimal reproduction

```synth
board "x" {
  layers 2
  minimum { via_diameter 0.8mm }
  minimum { via_drill 0.4mm }
}
```

## Suggested fix

Write all minimums in one block: `minimum { via_diameter 0.8mm via_drill 0.4mm }`.
